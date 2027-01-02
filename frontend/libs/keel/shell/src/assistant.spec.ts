import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootPrincipal, Descriptor, Envelope, Messages } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelScreenComponent,
  type KeelWorkspaceHost,
} from '@globalart/keel/renderer';
import {
  ASSISTANT_CREATE,
  ASSISTANT_LIST,
  ASSISTANT_OPTIONS,
  ASSISTANT_STATE,
  ASSISTANT_SWITCH,
  addressOf,
  auditSearchOf,
  configurationOf,
  expiryAfter,
  expiryOf,
  onlyAddresses,
  provideKeelShellViews,
} from '@globalart/keel/shell';
import { KEEL_PRINCIPALS, KeelMockClient, type CannedAnswer } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';

const ROOT = resolve(__dirname, '../../../../..');
const BOOT = JSON.parse(
  readFileSync(join(ROOT, 'contracts/fixtures/boot-none.json'), 'utf8'),
) as Boot;
const TOKEN_ID = '01J8A0000000000000000000C1';
const DAY_MS = 86_400_000;

const LIST: Descriptor = {
  keel: 1,
  name: ASSISTANT_LIST,
  module: 'auth',
  kind: 'list',
  mode: 'read',
  access: { level: 'user', permission: 'auth.token.read' },
  key: 'id',
  params: {},
  result: {},
  ui: {
    title: 'auth.assistant.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'principalLogin', type: 'text' },
      { key: 'rights', type: 'tags' },
      { key: 'expiresAt', type: 'datetime' },
      { key: 'lastUsedAt', type: 'datetime' },
    ],
    actions: [
      { id: 'create', role: 'new', screen: ASSISTANT_CREATE },
      {
        id: 'revoke',
        role: 'delete',
        function: 'auth.token.revoke',
        params: { id: '$id' },
        row_only: true,
      },
    ],
    row_actions: ['revoke'],
    empty: { title: 'auth.assistant.empty', action: 'create' },
  },
};

const CREATE: Descriptor = {
  keel: 1,
  name: ASSISTANT_CREATE,
  module: 'auth',
  kind: 'form',
  mode: 'write',
  access: { level: 'user', permission: 'auth.assistant.manage' },
  params: {
    type: 'object',
    properties: {
      name: { type: 'string', minLength: 1, maxLength: 64 },
      principalId: { type: ['string', 'null'], 'x-keel': { options: ASSISTANT_OPTIONS } },
      ipAllow: { type: ['array', 'null'], items: { type: 'string' } },
      change: { type: 'boolean', default: false },
      remove: { type: 'boolean', default: false },
      expiresAt: { type: ['string', 'null'], format: 'date-time' },
    },
    required: ['name'],
  },
  result: {},
  ui: {
    title: 'auth.assistant.create.title',
    pages: [
      { id: 'main', fields: ['name', 'principalId'] },
      { id: 'rights', fields: ['change', 'remove'] },
      { id: 'lifetime', fields: ['expiresAt', 'ipAllow'] },
    ],
    submit: 'auth.assistant.create.submit',
  },
};

const ROW = {
  id: TOKEN_ID,
  name: 'desk',
  principalId: '01J8A0000000000000000000B2',
  principalLogin: null,
  change: true,
  remove: false,
  rights: ['read', 'change'],
  ipAllow: ['192.0.2.0/24'],
  expiresAt: new Date(Date.now() + 5 * DAY_MS).toISOString(),
  lastUsedAt: null,
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 3; round += 1) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
    TestBed.inject(ApplicationRef).tick();
  }
}

async function render(
  func: string,
  answers: Record<string, CannedAnswer>,
  principal: BootPrincipal | null = BOOT.principal ?? null,
  messages: Messages = {},
) {
  const client = new KeelMockClient({
    boot: { ...BOOT, principal },
    descriptors: [LIST, CREATE],
    catalogue: { lang: 'en', messages },
    answers,
  });
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelShellViews(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  jest.spyOn(TestBed.inject(KeelNavigation), 'leave').mockImplementation(() => {});
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', func);
  fixture.componentRef.setInput('params', {});
  fixture.detectChanges();
  await settle(fixture);
  const element = fixture.nativeElement as HTMLElement;
  const find = <T extends HTMLElement>(selector: string): T => {
    const found = element.querySelector<T>(selector);
    if (found === null) {
      throw new Error(`nothing matches ${selector}`);
    }
    return found;
  };
  return {
    client,
    element,
    find,
    settle: () => settle(fixture),
    unsaved: () => fixture.componentInstance.unsaved(),
    async quit(): Promise<void> {
      fixture.destroy();
      await new Promise((done) => setTimeout(done, 0));
    },
  };
}

function listAnswers(enabled: boolean): Record<string, CannedAnswer> {
  return {
    [ASSISTANT_LIST]: ok({ data: [ROW], total: 1 }),
    [ASSISTANT_STATE]: ok({ enabled }),
    'settings.set': ok({}),
  };
}

describe('assistant access', () => {
  it('keeps the tokens in view and issues none while access is off', async () => {
    const view = await render(ASSISTANT_LIST, listAnswers(false));

    expect(view.find('[data-power]').textContent).toContain('auth.assistant.power.off');
    expect(view.element.textContent).toContain('auth.assistant.power.offKept');
    expect(view.element.textContent).toContain('desk');
    expect(view.element.textContent).toContain(ROW.principalId);
    expect(view.element.querySelectorAll('[data-right]')).toHaveLength(2);
    expect(view.find('[data-expiry]').getAttribute('data-expiry')).toBe('soon');
    expect(view.find<HTMLButtonElement>('button[data-action="create"]').disabled).toBe(true);
  });

  it('turns access on through the setting', async () => {
    const view = await render(ASSISTANT_LIST, listAnswers(false));

    view.find<HTMLInputElement>('phx-toggle input').click();
    await view.settle();

    expect(view.client.callsOf('settings.set').map((call) => call.params)).toEqual([
      { key: ASSISTANT_SWITCH, value: true },
    ]);
  });

  it('shows the state without a switch below administrator', async () => {
    const view = await render(ASSISTANT_LIST, listAnswers(true), KEEL_PRINCIPALS.reseller);

    expect(view.find('[data-power]').textContent).toContain('auth.assistant.power.on');
    expect(view.element.querySelector('phx-toggle')).toBeNull();
    expect(view.find<HTMLButtonElement>('button[data-action="create"]').disabled).toBe(false);
  });

  it('says nothing about the switch in the empty list while its state is unknown', async () => {
    const view = await render(ASSISTANT_LIST, {
      [ASSISTANT_LIST]: ok({ data: [], total: 0 }),
      [ASSISTANT_STATE]: {
        ok: false,
        error: { code: 'unavailable', key: 'keel.error.unavailable', requestId: 'req-refused' },
      },
    });
    const empty = view.find('phx-empty').textContent;

    expect(empty).toContain('auth.assistant.emptyText');
    expect(empty).not.toContain('auth.assistant.emptyOff');
    expect(empty).not.toContain('auth.assistant.emptyIssue');
  });

  it('shows the caller chosen as the user by their login', async () => {
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({
        data: [{ value: BOOT.principal?.id, label: 'owner' }],
        more: false,
      }),
    });

    expect(view.find('keel-field[data-field="principalId"] .trigger').textContent).toContain(
      'owner',
    );
  });

  it('shortens the lifetime with write rights until a lifetime is chosen by hand', async () => {
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({ data: [], more: false }),
    });
    const pressed = () => view.find('[data-days][aria-pressed="true"]').getAttribute('data-days');
    const toggle = async (right: string) => {
      view.find<HTMLInputElement>(`[data-control="${right}"] input`).click();
      await view.settle();
    };

    expect(pressed()).toBe('90');
    await toggle('change');
    expect(pressed()).toBe('30');
    expect(view.find('[data-risk]').getAttribute('data-risk')).toBe('on');

    view.find('[data-days="7"]').click();
    await view.settle();
    await toggle('remove');
    expect(pressed()).toBe('7');
  });

  it('shows the token once with the configuration that carries it', async () => {
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({
        data: [{ value: BOOT.principal?.id, label: 'owner' }],
        more: false,
      }),
      [ASSISTANT_CREATE]: ok({ id: TOKEN_ID, token: 'kmt_secret' }),
    });
    const name = view.find<HTMLInputElement>('keel-field[data-field="name"] input');
    name.value = 'desk';
    name.dispatchEvent(new Event('input'));
    await view.settle();

    view.find('button.save').click();
    await view.settle();

    expect(view.unsaved()).toBe(true);
    const [call] = view.client.callsOf(ASSISTANT_CREATE);
    expect(call?.params).toMatchObject({ name: 'desk', change: false, remove: false });
    expect(view.element.textContent).toContain('kmt_secret');
    expect(view.find('pre').textContent).toBe(
      configurationOf(addressOf(document.location.origin), 'kmt_secret'),
    );
    expect(view.find('[data-certificate]').textContent).toContain(
      'auth.assistant.once.certificate',
    );
  });

  it('X and Cancel ask before typed input or a shown token is dropped, Done does not', async () => {
    const confirmDiscard = jest.fn().mockResolvedValue(false);
    const host: Partial<KeelWorkspaceHost> = {
      activeId: () => null,
      canLeave: () => true,
      retitle: () => undefined,
      confirmDiscard,
    };
    TestBed.configureTestingModule({ providers: [{ provide: KEEL_WORKSPACE, useValue: host }] });
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({
        data: [{ value: BOOT.principal?.id, label: 'owner' }],
        more: false,
      }),
      [ASSISTANT_CREATE]: ok({ id: TOKEN_ID, token: 'kmt_secret' }),
    });
    const leave = jest.mocked(TestBed.inject(KeelNavigation).leave);
    const press = async (selector: string): Promise<void> => {
      view.find(selector).click();
      await view.settle();
    };
    const name = view.find<HTMLInputElement>('keel-field[data-field="name"] input');
    name.value = 'desk';
    name.dispatchEvent(new Event('input'));
    await view.settle();

    await press('button.cancel');
    await press('phx-form-sheet .header__close');
    expect(confirmDiscard).toHaveBeenCalledTimes(2);

    await press('button.save');
    await press('keel-assistant-issued .header__close');
    expect(confirmDiscard).toHaveBeenCalledTimes(3);
    expect(leave).not.toHaveBeenCalled();

    await press('keel-assistant-issued button.done');
    expect(confirmDiscard).toHaveBeenCalledTimes(3);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(view.unsaved()).toBe(false);
  });

  it('says that a token was issued when the form is closed before it arrives', async () => {
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({
        data: [{ value: BOOT.principal?.id, label: 'owner' }],
        more: false,
      }),
      [ASSISTANT_CREATE]: ok({ id: TOKEN_ID, token: 'kmt_secret' }),
    });
    const warning = jest.spyOn(TestBed.inject(PhxToastService), 'warning');
    const name = view.find<HTMLInputElement>('keel-field[data-field="name"] input');
    name.value = 'desk';
    name.dispatchEvent(new Event('input'));
    await view.settle();

    view.find('button.save').click();
    await view.quit();

    expect(warning).toHaveBeenCalledWith('auth.assistant.once.unseen', {
      title: 'auth.assistant.create.title',
      timeout: 0,
      closable: true,
    });
  });

  it('takes that message away when the session ends', async () => {
    const view = await render(ASSISTANT_CREATE, {
      [ASSISTANT_OPTIONS]: ok({
        data: [{ value: BOOT.principal?.id, label: 'owner' }],
        more: false,
      }),
      [ASSISTANT_CREATE]: ok({ id: TOKEN_ID, token: 'kmt_secret' }),
    });
    const toasts = TestBed.inject(PhxToastService);
    toasts.closeAll();
    const name = view.find<HTMLInputElement>('keel-field[data-field="name"] input');
    name.value = 'desk';
    name.dispatchEvent(new Event('input'));
    await view.settle();
    view.find('button.save').click();
    await view.quit();
    expect(toasts.count()).toBe(1);

    view.client.expire();
    await new Promise((done) => setTimeout(done, 0));
    expect(toasts.count()).toBe(0);
  });

  it('calls a network one address only when its prefix covers one', () => {
    expect(onlyAddresses(['192.0.2.7', '192.0.2.8/32', '2001:db8::1/128'])).toBe(true);
    expect(onlyAddresses(['192.0.2.0/24'])).toBe(false);
    expect(onlyAddresses(['2001:db8::/32'])).toBe(false);
  });

  it('lists a single address without its host prefix and a network with it', async () => {
    const rows = [
      { ...ROW, ipAllow: ['198.51.100.7/32', '2001:db8::1/128'] },
      { ...ROW, id: '01J8A0000000000000000000C2', ipAllow: ['2001:db8::/32'] },
    ];
    const view = await render(
      ASSISTANT_LIST,
      { ...listAnswers(true), [ASSISTANT_LIST]: ok({ data: rows, total: rows.length }) },
      BOOT.principal ?? null,
      { auth: { assistant: { net: { address: 'only {nets}', network: 'within {nets}' } } } },
    );

    expect(view.element.textContent).toContain('only 198.51.100.7, 2001:db8::1');
    expect(view.element.textContent).toContain('within 2001:db8::/32');
    expect(view.element.textContent).not.toContain('/128');
  });

  it('counts the lifetime against the clock', () => {
    const now = new Date('2026-12-30T12:00:00Z');

    expect(expiryOf(expiryAfter(now, 30), now)).toEqual({ days: 30, state: 'valid' });
    expect(expiryOf(expiryAfter(now, 7), now)).toEqual({ days: 7, state: 'soon' });
    expect(expiryOf('2026-12-30T11:59:59Z', now)).toEqual({ days: 0, state: 'expired' });
    expect(Date.parse(expiryAfter(now, 365))).toBeLessThan(now.getTime() + 365 * DAY_MS);
    expect(auditSearchOf(TOKEN_ID)).toBe(`assistant:${TOKEN_ID}`);
  });
});
