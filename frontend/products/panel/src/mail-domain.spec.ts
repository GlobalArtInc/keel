import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { provideKeelPanel } from '@globalart/keel-panel';
import type { Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelFormScreenComponent,
  KeelNavigation,
  KeelScreenComponent,
  type KeelWorkspaceHost,
} from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump, type DumpLevel } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import {
  shownRow,
  summaryOf,
  type CheckRow,
  type CheckStatus,
  type MailRecord,
} from './mail-domain/mail-domain';

const DUMP = resolve(__dirname, '../../../../contracts/dump');
const CHECK = 'hosting.mail.domain.check';
const CREATE = 'hosting.mail.domain.create';
const RECORDS = 'hosting.mail.record.list';
const KEY = 'hosting.mail.key.get';
const DOMAIN = 'example.com';
const ID = '01J9ZX0000000000000000MAIL';

const NEEDED: MailRecord[] = [
  { name: DOMAIN, type: 'MX', value: DOMAIN, priority: 10 },
  { name: DOMAIN, type: 'TXT', value: 'v=spf1 mx -all', priority: null },
  { name: `_dmarc.${DOMAIN}`, type: 'TXT', value: 'v=DMARC1; p=none', priority: null },
];

const DKIM: MailRecord = {
  name: `keel20261229._domainkey.${DOMAIN}`,
  type: 'TXT',
  value: 'v=DKIM1; k=rsa; p=QUJD',
  priority: null,
};

const SIGNING_KEY = {
  selector: 'keel20261229',
  kind: 'RSA 2048',
  state: 'signing',
  createdAt: '2026-12-29T21:00:00Z',
  signingAt: '2026-12-29T21:20:00Z',
};

const WAITING_KEY = { ...SIGNING_KEY, state: 'new', signingAt: null };
const NO_KEY = { keys: [], signing: 'none', startsByItself: false };

function signed(
  keys: unknown[],
  signing: string | null,
  rows: CheckRow[],
  startsByItself = false,
  check: Envelope = ok({ rows }),
  setup: Setup = {},
) {
  return render(
    'admin',
    CHECK,
    {
      [RECORDS]: ok({ records: [...NEEDED, DKIM], zone: null }),
      [CHECK]: check,
      [KEY]: ok({ keys, signing, startsByItself }),
    },
    setup,
  );
}

function neverChecked(client: KeelMockClient): void {
  const call = client.call.bind(client);
  jest
    .spyOn(client, 'call')
    .mockImplementation(((func: string, params?: unknown) =>
      func === CHECK ? new Subject<Envelope>() : call(func, params)) as KeelMockClient['call']);
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-mail' } };
}

function row(record: string, status: CheckStatus, key: string): CheckRow {
  return { record, status, key: `hosting.mail.check.${key}`, params: {}, found: null };
}

interface Setup {
  level?: 'owner';
  workspace?: KeelWorkspaceHost;
  client?: (client: KeelMockClient) => void;
}

function workspaceOf(part: Partial<KeelWorkspaceHost>): KeelWorkspaceHost {
  return {
    activeId: () => null,
    expectChild: () => undefined,
    retitle: () => undefined,
    leaveChild: () => false,
    canLeave: () => true,
    refreshes: new Subject<void>(),
    listState: () => null,
    saveListState: () => undefined,
    ...part,
  };
}

function clipboard(): jest.Mock {
  const writeText = jest.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  return writeText;
}

function click(fixture: ComponentFixture<unknown>, selector: string): void {
  const element = (fixture.nativeElement as HTMLElement).querySelector<HTMLElement>(selector);
  if (element === null) {
    throw new Error(`${selector} is not on the page`);
  }
  element.click();
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  level: DumpLevel,
  func: string,
  answers: Record<string, Envelope | Envelope[]>,
  setup: Setup = {},
): Promise<ComponentFixture<KeelScreenComponent>> {
  const fixtures = fixturesOf(readDump(DUMP, level));
  const boot = fixtures.boot;
  if (setup.level !== undefined && boot?.principal) {
    fixtures.boot = { ...boot, principal: { ...boot.principal, level: setup.level } };
  }
  const client = new KeelMockClient({
    ...fixtures,
    answers: { [KEY]: ok(NO_KEY), ...answers },
  });
  setup.client?.(client);
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelPanel(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
      ...(setup.workspace ? [{ provide: KEEL_WORKSPACE, useValue: setup.workspace }] : []),
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', func);
  fixture.componentRef.setInput('params', func === CHECK ? { id: ID } : {});
  fixture.detectChanges();
  await settle(fixture);
  return fixture;
}

function page(level: DumpLevel, zone: string | null, rows: CheckRow[], setup: Setup = {}) {
  return render(
    level,
    CHECK,
    { [RECORDS]: ok({ records: NEEDED, zone }), [CHECK]: ok({ rows }) },
    setup,
  );
}

function textOf(fixture: ComponentFixture<unknown>, selector: string): string | null {
  const element = (fixture.nativeElement as HTMLElement).querySelector(selector);
  return element?.textContent?.replace(/\s+/g, ' ').trim() ?? null;
}

function toneOf(fixture: ComponentFixture<unknown>, selector: string): string | null {
  const element = (fixture.nativeElement as HTMLElement).querySelector(selector);
  return element?.getAttribute('data-tone') ?? null;
}

function t(key: string, params?: Record<string, unknown>): string {
  return TestBed.inject(KeelI18n).t(key, params);
}

describe('the page of a mail domain', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('counts what is to fix before warnings, the administrator, unknowns and all fine', () => {
    const context = { admin: false, publishable: false, records: [] };
    const rows = [
      row('mx', 'error', 'mx.elsewhere'),
      row('spf', 'warning', 'spf.several'),
      row('ptr', 'error', 'ptr.other'),
      row('dkim', 'unknown', 'unanswered'),
      row('dmarc', 'ok', 'dmarc.none'),
    ].map((one) => shownRow(one, context));
    const expected = ['error', 'warning', 'admin', 'unknown', 'ok'];
    expected.forEach((status, index) => {
      const left = rows.filter((one) => expected.indexOf(one.status) >= index);
      expect(summaryOf(left).key).toBe(`hosting.mail.check.sum.${status}`);
    });
    expect(summaryOf(rows).params).toEqual({ count: 1 });
  });

  it('leaves the reverse record to the administrator below that level', () => {
    const wrong = row('ptr', 'error', 'ptr.other');
    const client = shownRow(wrong, { admin: false, publishable: false, records: [] });
    expect(client.status).toBe('admin');
    expect(client.say.key).toBe('hosting.mail.check.ptr.other_client');
    expect(client.hint?.key).toBe('hosting.mail.check.by_admin');
    const admin = shownRow(wrong, { admin: true, publishable: false, records: [] });
    expect(admin.status).toBe('error');
    expect(admin.say.key).toBe('hosting.mail.check.ptr.other');
  });

  it('points a missing record of a zone here to the publish button', async () => {
    const fixture = await page('admin', 'zone-1', [row('dmarc', 'error', 'dmarc.missing')]);
    expect(textOf(fixture, '[data-record="dmarc"] .check__say')).toBe(
      t('hosting.mail.check.dmarc.missing_here'),
    );
    expect(textOf(fixture, '.publish-records')).toBe(t('hosting.mail.domain.action.publish'));
    expect(textOf(fixture, '.copy-all')).toBeNull();
    expect(textOf(fixture, '.lead a')).toBe(t('hosting.mail.zone.open'));
  });

  it('shows the record to add to a zone elsewhere', async () => {
    const fixture = await page('admin', null, [row('dmarc', 'error', 'dmarc.missing')]);
    expect(textOf(fixture, '[data-record="dmarc"] .check__say')).toBe(
      t('hosting.mail.check.dmarc.missing'),
    );
    expect(textOf(fixture, '[data-record="dmarc"] .record__value .record__text')).toBe(
      'v=DMARC1; p=none',
    );
    expect(textOf(fixture, '.copy-all')).toBe(t('hosting.mail.record.copy_all'));
    expect(textOf(fixture, '.publish-records')).toBeNull();
  });

  it('tells to add the DKIM record by hand when the panel cannot put it into the zone', () => {
    const missing = row('dkim', 'error', 'dkim.missing_here');
    const context = { admin: true, publishable: false, records: [...NEEDED, DKIM] };
    const byHand = shownRow(missing, context);
    expect(byHand.say.key).toBe('hosting.mail.check.dkim.missing');
    expect(byHand.needed).toBe(DKIM);
    const published = shownRow(missing, { ...context, publishable: true });
    expect(published.say.key).toBe('hosting.mail.check.dkim.missing_here');
    expect(published.missing).toBe(true);
  });

  it('shows the DKIM record that replaces a wrong one and does not copy it as missing', async () => {
    const writeText = clipboard();
    const fixture = await signed([SIGNING_KEY], 'signing', [
      row('dkim', 'error', 'dkim.wrong'),
      row('dmarc', 'error', 'dmarc.missing'),
    ]);
    expect(textOf(fixture, '[data-record="dkim"] .record__value .record__text')).toBe(DKIM.value);
    click(fixture, '.copy-all');
    expect(writeText).toHaveBeenCalledWith(`_dmarc.${DOMAIN}\tTXT\tv=DMARC1; p=none`);
  });

  it('names the key that signs, since when and of which type', async () => {
    const fixture = await signed([SIGNING_KEY], 'signing', [row('dkim', 'ok', 'dkim.ok')]);
    expect(textOf(fixture, 'panel-mail-key [data-field="state"] dd')).toBe(
      t('hosting.mail.key.state.signing'),
    );
    expect(textOf(fixture, 'panel-mail-key [data-field="selector"] dd')).toBe('keel20261229');
    expect(textOf(fixture, 'panel-mail-key [data-field="since"] dd')).toContain('2026');
    expect(textOf(fixture, 'panel-mail-key [data-field="kind"] dd')).toBe('RSA 2048');
  });

  it('says why a key that waits for its record signs nothing yet', async () => {
    const missing = [row('dkim', 'error', 'dkim.missing')];
    const fixture = await signed([WAITING_KEY], 'new', missing, true);
    expect(textOf(fixture, 'panel-mail-key .state')).toBe(t('hosting.mail.key.state.new'));
    expect(textOf(fixture, 'panel-mail-key .hint')).toBe(t('hosting.mail.key.waiting'));
    expect(textOf(fixture, 'panel-mail-key dl')).toBeNull();
  });

  it('promises no signing while the setup is unfinished or the signer is down', async () => {
    const fixture = await signed([WAITING_KEY], 'new', [row('dkim', 'warning', 'dkim.setup')]);
    expect(textOf(fixture, 'panel-mail-key .state')).toBe(t('hosting.mail.key.state.new'));
    expect(textOf(fixture, 'panel-mail-key .hint')).toBeNull();
  });

  it.each(['dkim.missing', 'dkim.wrong', 'dkim.signer_down', 'unanswered'])(
    'says that nothing is signed now whatever the check answers: %s',
    async (key) => {
      const fixture = await signed([SIGNING_KEY], 'stopped', [row('dkim', 'error', key)]);
      const state = '[data-field="state"] .state';
      expect(textOf(fixture, state)).toBe(t('hosting.mail.domain.signing.stopped'));
      expect(toneOf(fixture, state)).toBe('danger');
    },
  );

  it('does not say a key signs while that is not known', async () => {
    const failed: Envelope = {
      ok: false,
      error: { code: 'unavailable', key: 'keel.error.internal', requestId: 'r' },
    };
    const unanswered = ok({ rows: [row('dkim', 'unknown', 'dkim.unknown')] });
    const cases: [Envelope, Setup][] = [
      [unanswered, { client: neverChecked }],
      [failed, {}],
      [unanswered, {}],
    ];
    for (const [check, setup] of cases) {
      const fixture = await signed([SIGNING_KEY], null, [], false, check, setup);
      const state = '[data-field="state"] .state';
      expect(textOf(fixture, state)).toBe(t('hosting.mail.check.status.unknown'));
      expect(toneOf(fixture, state)).toBe('muted');
      TestBed.resetTestingModule();
    }
  });

  it('leads the administrator to the components while the setup of the mail is not finished', async () => {
    const rows = [row('dkim', 'warning', 'dkim.setup')];
    const admin = await page('admin', null, rows);
    expect(textOf(admin, '[data-record="dkim"] .check__say')).toBe(
      t('hosting.mail.check.dkim.setup'),
    );
    expect(textOf(admin, '[data-record="dkim"] .check__setup a')).toBe(
      t('hosting.mail.check.dkim.setup_open'),
    );
    TestBed.resetTestingModule();
    const client = await page('user', null, rows);
    expect(textOf(client, '[data-record="dkim"] .check__setup')).toBeNull();
    expect(textOf(client, '[data-record="dkim"] .check__hint')).toBe(
      t('hosting.mail.check.by_admin'),
    );
  });

  it('shows why the key could not be read and reads it again', async () => {
    const fixture = await render('admin', CHECK, {
      [RECORDS]: ok({ records: NEEDED, zone: null }),
      [CHECK]: ok({ rows: [] }),
      [KEY]: [
        { ok: false, error: { code: 'unavailable', key: 'keel.error.internal', requestId: 'r' } },
        ok(NO_KEY),
      ],
    });
    click(fixture, 'phx-panel.signing phx-error button');
    await settle(fixture);
    expect(textOf(fixture, 'panel-mail-key')).toBe(t('hosting.mail.domain.signing.none'));
  });

  it('offers the outside address to the administrator alone', async () => {
    const unknown = [row('mx', 'unknown', 'address_unknown')];
    const admin = await page('admin', null, unknown);
    expect(textOf(admin, '[data-record="mx"] .check__say')).toBe(
      t('hosting.mail.check.no_address'),
    );
    expect(textOf(admin, '.enter-address')).toBe(t('host.address.notice.open'));
    TestBed.resetTestingModule();
    const client = await page('user', null, unknown);
    expect(textOf(client, '.enter-address')).toBeNull();
    expect(textOf(client, 'phx-banner.address')).toContain(t('hosting.mail.check.by_admin'));
  });

  it('copies the records that are missing and no other', async () => {
    const writeText = clipboard();
    const fixture = await page('admin', null, [
      row('mx', 'ok', 'mx.ok'),
      row('spf', 'error', 'spf.refused'),
      row('dmarc', 'error', 'dmarc.missing'),
    ]);
    click(fixture, '.copy-all');
    expect(writeText).toHaveBeenCalledWith(`_dmarc.${DOMAIN}\tTXT\tv=DMARC1; p=none`);
  });

  it('takes the owner for an administrator', async () => {
    const unknown = [row('mx', 'unknown', 'address_unknown')];
    const owner = await page('admin', null, unknown, { level: 'owner' });
    expect(textOf(owner, '.enter-address')).toBe(t('host.address.notice.open'));
  });

  it('keeps a short word of a record on one line', async () => {
    const refused = {
      ...row('spf', 'error', 'spf.refused'),
      params: { add: `ip6:2001:db8:1111:2222:3333:4444:5555:6666 -all` },
    };
    const fixture = await page('admin', null, [refused]);
    const host = fixture.nativeElement as HTMLElement;
    const whole = Array.from(host.querySelectorAll('.add__value .whole'), (one) => one.textContent);
    expect(whole).toEqual(['-all']);
    expect(textOf(fixture, '.add__value')).toBe(refused.params.add);
  });

  it('does not offer to publish again after the records went into the zone', async () => {
    const run = jest.spyOn(KeelActionRunner.prototype, 'run').mockResolvedValue({
      ok: true,
      data: { added: 0, same: 3, taken: 0, full: 0, elsewhere: 0 },
      meta: { requestId: 'r' },
    });
    const fixture = await page('admin', 'zone-1', [row('dmarc', 'error', 'dmarc.missing')]);
    click(fixture, '.publish-records');
    await settle(fixture);
    expect(textOf(fixture, '.publish-records')).toBeNull();
    expect(textOf(fixture, 'phx-banner.published')).toContain(
      t('hosting.mail.record.published_text'),
    );
    expect(textOf(fixture, '[data-record="dmarc"] .check__say')).toBeNull();
    run.mockRestore();
  });

  it('says nothing about a zone it may not see', async () => {
    const fixture = await render('admin', CHECK, {
      [RECORDS]: ok({ records: NEEDED, zone: null, zoneHidden: true }),
      [CHECK]: ok({ rows: [row('dmarc', 'error', 'dmarc.missing')] }),
    });
    expect(textOf(fixture, '.lead')).toBeNull();
    expect(textOf(fixture, 'phx-banner.elsewhere')).toContain(
      t('hosting.mail.record.hidden_title'),
    );
    expect(textOf(fixture, 'phx-banner.elsewhere')).not.toContain(
      t('hosting.mail.record.elsewhere_title'),
    );
  });

  it('waits for a check that already runs and takes no refresh until it ends', async () => {
    const checks: Subject<Envelope>[] = [];
    const held = (client: KeelMockClient): void => {
      const call = client.call.bind(client);
      jest.spyOn(client, 'call').mockImplementation(((func: string, params?: unknown) => {
        if (func !== CHECK) {
          return call(func, params);
        }
        const asked = new Subject<Envelope>();
        checks.push(asked);
        return asked;
      }) as KeelMockClient['call']);
    };
    const refreshes = new Subject<void>();
    const fixture = await render(
      'admin',
      CHECK,
      { [RECORDS]: ok({ records: NEEDED, zone: null }) },
      { workspace: workspaceOf({ refreshes }), client: held },
    );
    const client = TestBed.inject(KeelClient) as KeelMockClient;
    refreshes.next();
    checks[0].next({
      ok: false,
      error: { code: 'conflict', key: 'hosting.mail.domain.error.checking', requestId: 'r' },
    });
    refreshes.next();
    expect(client.callsOf(RECORDS)).toHaveLength(1);
    expect(checks).toHaveLength(1);
    await new Promise((done) => setTimeout(done, 2100));
    expect(checks).toHaveLength(2);
    checks[1].next(ok({ rows: [row('dmarc', 'ok', 'dmarc.none')] }));
    fixture.detectChanges();
    expect(textOf(fixture, 'phx-error')).toBeNull();
    expect(textOf(fixture, '[data-record="dmarc"] .check__say')).toBe(
      t('hosting.mail.check.dmarc.none'),
    );
    refreshes.next();
    expect(client.callsOf(RECORDS)).toHaveLength(2);
  }, 15_000);

  it('offers no cancel on a tab that cannot be left', async () => {
    const pinned = workspaceOf({ canLeave: () => false });
    const fixture = await render('admin', CREATE, {}, { workspace: pinned });
    expect(textOf(fixture, '.cancel')).toBeNull();
    TestBed.resetTestingModule();
    const open = await render('admin', CREATE, {}, { workspace: workspaceOf({}) });
    expect(textOf(open, '.cancel')).not.toBeNull();
  });

  it('opens the page of a new domain only when records are left to add', async () => {
    const fixture = await render('admin', CREATE, {});
    const navigation = TestBed.inject(KeelNavigation);
    const replace = jest.spyOn(navigation, 'replace').mockResolvedValue(true);
    const leave = jest.spyOn(navigation, 'leave').mockReturnValue(undefined);
    const form = fixture.debugElement.query(By.directive(KeelFormScreenComponent))
      .componentInstance as KeelFormScreenComponent;

    form.saved.emit({ ok: true, data: { id: ID, needsRecords: false }, meta: { requestId: 'r' } });
    expect(replace).not.toHaveBeenCalled();
    expect(leave).toHaveBeenCalledTimes(1);

    form.saved.emit({ ok: true, data: { id: ID, needsRecords: true }, meta: { requestId: 'r' } });
    expect(replace).toHaveBeenCalledWith({ screen: CHECK, params: { id: ID } });
    expect(leave).toHaveBeenCalledTimes(1);
  });
});
