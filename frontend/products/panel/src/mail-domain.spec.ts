import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { provideKeelPanel } from '@globalart/keel-panel';
import type { Envelope } from '@globalart/keel/meta';
import {
  KeelFormScreenComponent,
  KeelNavigation,
  KeelScreenComponent,
} from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump, type DumpLevel } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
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
const DOMAIN = 'example.com';
const ID = '01J9ZX0000000000000000MAIL';

const NEEDED: MailRecord[] = [
  { name: DOMAIN, type: 'MX', value: DOMAIN, priority: 10 },
  { name: DOMAIN, type: 'TXT', value: 'v=spf1 mx -all', priority: null },
  { name: `_dmarc.${DOMAIN}`, type: 'TXT', value: 'v=DMARC1; p=none', priority: null },
];

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-mail' } };
}

function row(record: string, status: CheckStatus, key: string): CheckRow {
  return { record, status, key: `hosting.mail.check.${key}`, params: {}, found: null };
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
  answers: Record<string, Envelope>,
): Promise<ComponentFixture<KeelScreenComponent>> {
  const client = new KeelMockClient({ ...fixturesOf(readDump(DUMP, level)), answers });
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelPanel(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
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

function page(level: DumpLevel, zone: string | null, rows: CheckRow[]) {
  return render(level, CHECK, {
    [RECORDS]: ok({ records: NEEDED, zone }),
    [CHECK]: ok({ rows }),
  });
}

function textOf(fixture: ComponentFixture<unknown>, selector: string): string | null {
  const element = (fixture.nativeElement as HTMLElement).querySelector(selector);
  return element?.textContent?.replace(/\s+/g, ' ').trim() ?? null;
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
