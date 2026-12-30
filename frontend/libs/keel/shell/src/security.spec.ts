import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { getDebugNode } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import {
  AUTH_IDENTITY_LINK,
  AUTH_IDENTITY_OVERVIEW,
  AUTH_IDENTITY_UNLINK,
  AUTH_PASSKEY_ADD,
  AUTH_PASSKEY_BEGIN,
  AUTH_PASSKEY_DELETE,
  KeelBoot,
  KeelClient,
  KeelI18n,
  type Catalogue,
  type Fetched,
  type IdentityOverview,
  type OwnMethod,
} from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope, Messages } from '@globalart/keel/meta';
import { KEEL_OPEN_EXTERNAL, KeelScreenComponent, injectKeelViews } from '@globalart/keel/renderer';
import {
  ADDRESS_GET,
  ADDRESS_SET,
  ATTEMPT_LIFETIME_MS,
  ATTEMPT_PREFIX,
  KEEL_PAGE_ADDRESS,
  KeelAssistantFormComponent,
  KeelAssistantListComponent,
  KeelMethodFormComponent,
  KeelSecurityComponent,
  KeelSettingsValueComponent,
  KeelSignInState,
  LEAVE_PATIENCE_MS,
  PASSWORD_SET,
  SHELL_VIEWS,
  TOTP_CONFIRM,
  TOTP_DISABLE,
  TOTP_ENROLL,
  keelProviders,
  ownAddressDescriptor,
  ownPasswordDescriptor,
  provideKeelShellViews,
  qrOf,
  viewBoxOf,
  type KeelOwnerConfirmComponent,
  type KeelPasswordChangeComponent,
} from '@globalart/keel/shell';
import { KeelMockClient } from '@globalart/keel/testing';
import {
  PhxModalService,
  PhxTabsService,
  PhxToastService,
  providePhoenixIcons,
} from '@globalart/phoenix-ui';
import { of, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const SNAPSHOTS = resolve(__dirname, '../../../../../crates/system/tests/snapshots');
const VIEWS = resolve(__dirname, '../../../../apps/shell/views.json');
const SECRET = 'JBSWY3DPEHPK3PXP';
const URI = `otpauth://totp/keel:res1?secret=${SECRET}&issuer=keel`;
const CODES = [
  'A2B3C4D5E6',
  'F7G8H9J2K3',
  'L4M5N6P7Q8',
  'R9S2T3U4V5',
  'W6X7Y8Z2A3',
  'B4C5D6E7F8',
  'G9H2J3K4L5',
  'M6N7P8Q9R2',
  'S3T4U5V6W7',
  'X8Y9Z2A3B4',
];

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

function snapshot(func: string, level: string): Descriptor {
  const text = readFileSync(join(SNAPSHOTS, `${func}@${level}.snap`), 'utf8');
  const body = text.slice(text.indexOf('\n---\n', text.indexOf('---\n') + 4) + 5);
  return JSON.parse(body) as Descriptor;
}

const ENROLL = snapshot(TOTP_ENROLL, 'user');
const PASSWORD = snapshot(PASSWORD_SET, 'admin');
const ADDRESS = snapshot(ADDRESS_SET, 'user');
const PRINCIPAL_ID = '01J9Q3W6B1R8N5X2K4T7M0V9A1';
const NO_ADDRESS = { principal: PRINCIPAL_ID, value: null, verified: false, verifiedAt: null };

const DAY = '2026-12-24T10:00:00Z';
const GOOGLE: OwnMethod = {
  id: 'm-google',
  kind: 'google',
  name: 'Google',
  enabled: true,
  trusted: false,
  identity: { id: 'i-google', label: '<img src=x onerror=alert(1)>', createdAt: DAY },
};
const GITHUB: OwnMethod = {
  id: 'm-github',
  kind: 'github',
  name: 'GitHub',
  enabled: true,
  trusted: false,
};
const SSO: OwnMethod = {
  id: 'm-sso',
  kind: 'oidc',
  name: 'Example SSO',
  enabled: false,
  trusted: true,
  identity: { id: 'i-sso', label: null, createdAt: DAY },
};
const APPLE: OwnMethod = {
  id: 'm-apple',
  kind: 'apple',
  name: 'Apple',
  enabled: false,
  trusted: false,
};
const LAPTOP = { id: 'k-1', name: 'MacBook Pro', createdAt: DAY, usable: true };
const OLD_KEY = { id: 'k-2', name: 'Old key', createdAt: DAY, usable: false };

const MESSAGES: Messages = {
  menu: { system: 'System' },
  auth: {
    password: {
      set: { title: 'Change password' },
      current: 'Current password',
      password: 'New password',
    },
    address: {
      set: { title: 'Set the email address' },
      value: 'Email address',
      current: 'Current password',
    },
    totp: {
      code: 'Code',
      enroll: { title: 'Set up a second factor' },
      disable: { title: 'Disable the second factor' },
    },
    error: {
      code: 'The code is wrong',
      credentials: 'The login or the password is wrong',
      own_session: 'Sign in to this login yourself first',
      passkey_exists: 'This passkey is already added',
      passkey_unsupported: 'This kind of passkey is not supported',
      current_required: 'The current password is required',
      totp_enrolled: 'A second factor is already enrolled; disable it first',
    },
  },
  keel: {
    brand: 'Keel',
    page: { main: 'Main' },
    level: { reseller: 'Reseller' },
    account: { list: { title: 'Accounts' } },
    principal: { list: { title: 'Principals' } },
    product: { list: { title: 'Products' } },
    confirm: { one: 'Continue with {action}?' },
    action: { save: 'Save', retry: 'Retry', done: '{action} completed', finish: 'Finish' },
    error: { request: '{message} (request {id})', forbidden: 'You are not allowed to do this' },
    shell: {
      user: {
        language: 'Language',
        theme: 'Theme',
        sessions: 'Sessions',
        tokens: 'API tokens',
        security: 'Security',
        logout: 'Log out',
      },
      language: { en: 'English', ru: 'Russian' },
      reset: { failed: 'The request failed; try again' },
      rail: { notifications: 'Notifications', tasks: 'Tasks', help: 'Help', later: 'Later' },
      security: {
        title: 'Security',
        password: 'Password',
        ways: 'Ways to sign in',
        changed: 'Changed {date}',
        change: 'Change',
        managed: 'Set by an administrator',
        passkeys: 'Passkeys',
        passkey_name: 'Name of the passkey',
        passkey_added: '{name}, added {date}',
        passkey_elsewhere: 'added for another address',
        add: 'Add',
        add_another: 'Add another',
        remove: 'Remove',
        revoke_note:
          'Sessions opened this way are closed and API tokens created from them stop working.',
        linked: 'Linked {date}',
        linked_label: '{label}, linked {date}',
        not_linked: 'Not linked',
        link: 'Link',
        unlink: 'Unlink',
        link_done: '{name} is linked',
        link_done_as: '{name} ({label}) is linked',
        totp: 'Second factor',
        totp_app: 'Authenticator app',
        enrolled: 'Asked after every linked service',
        enrolled_except: 'Asked after every linked service except {names}',
        not_enrolled: 'No second factor is enrolled',
        enroll: 'Set up',
        confirm: 'Confirm',
        disable: 'Disable',
        secret: 'Secret',
        secret_hint: 'Scan the code or enter the secret, then confirm with a code',
        recovery: 'Recovery codes',
        recovery_hint: 'Store these codes now: they are shown only once',
        address: 'Email address',
        address_none: 'No address is set, so the password cannot be reset by mail',
        address_verified: '{value} is confirmed and receives password reset links',
        address_pending: '{value} waits for confirmation: open the link in the mail sent to it',
        address_sent: 'A confirmation mail is on its way to {value}',
      },
    },
  },
};

function bootWith(totp: boolean): Boot {
  const boot = load<Boot>('boot.json');
  if (boot.principal) {
    boot.principal.totp = totp;
    boot.principal.lang = 'en';
  }
  return boot;
}

function ok(data: unknown, requestId = 'req-security'): Envelope {
  return { ok: true, data, meta: { requestId } };
}

function refused(key: string, path?: string): Envelope {
  const error: Envelope = {
    ok: false,
    error: {
      code: path === undefined ? 'unauthenticated' : 'validation',
      key: path === undefined ? key : 'keel.error.validation',
      requestId: 'req-refused',
    },
  };
  if (!error.ok && path !== undefined) {
    error.error.fields = [{ path, key }];
  }
  return error;
}

function overview(change: Partial<IdentityOverview> = {}): Envelope {
  const whole: IdentityOverview = {
    editable: true,
    password: { set: true, changedAt: DAY },
    passkeys: { offered: true, items: [] },
    methods: [GOOGLE, GITHUB],
    ...change,
  };
  return ok(whole);
}

class SecurityClient extends KeelMockClient {
  current: Boot;
  boots = 0;

  constructor(
    boot: Boot,
    answers: Record<string, Envelope | Envelope[]>,
    private readonly after: Partial<Record<string, Boot>> = {},
  ) {
    super({
      boot,
      descriptors: [ENROLL, PASSWORD, ADDRESS],
      answers: {
        [ADDRESS_GET]: ok(NO_ADDRESS),
        [AUTH_IDENTITY_OVERVIEW]: overview(),
        ...answers,
      },
    });
    this.current = boot;
  }

  override boot(): Observable<Fetched<Boot> | null> {
    this.boots += 1;
    return of({ body: this.current, etag: `"${this.current.meta}-${this.boots}"` });
  }

  override catalogue(lang: string): Observable<Fetched<Catalogue> | null> {
    return of({ body: { lang, messages: MESSAGES }, etag: null });
  }

  override call<T = unknown>(func: string, params?: unknown): Observable<Envelope<T>> {
    const answered = super.call<T>(func, params);
    const next = this.after[func];
    if (next !== undefined) {
      this.current = next;
    }
    return answered;
  }
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

async function render(client: SecurityClient): Promise<ComponentFixture<KeelScreenComponent>> {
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
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', TOTP_ENROLL);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function overlay(): HTMLElement {
  const container = document.querySelector<HTMLElement>('.cdk-overlay-container');
  if (container === null) {
    throw new Error('no overlay container');
  }
  return container;
}

function click(target: Element | null): void {
  if (!(target instanceof HTMLElement)) {
    throw new Error('nothing to click');
  }
  target.click();
}

function type(input: Element | null, value: string): void {
  if (!(input instanceof HTMLInputElement)) {
    throw new Error('no input to type into');
  }
  input.value = value;
  input.dispatchEvent(new Event('input'));
}

function submit(form: Element | null): void {
  if (!(form instanceof HTMLFormElement)) {
    throw new Error('no form to submit');
  }
  form.dispatchEvent(new Event('submit'));
}

function row(element: HTMLElement, kind: string): HTMLElement {
  const found = element.querySelector<HTMLElement>(`[data-row="${kind}"]`);
  if (found === null) {
    throw new Error(`no row ${kind}`);
  }
  return found;
}

function dialog(): HTMLElement {
  const found = overlay().querySelector<HTMLElement>('phx-modal keel-owner-confirm');
  if (found === null) {
    throw new Error('no confirmation dialog');
  }
  return found;
}

function answerConfirm(label: string): void {
  const button = [...overlay().querySelectorAll<HTMLElement>('phx-confirm button')].find(
    (entry) => entry.textContent?.trim() === label,
  );
  click(button ?? null);
}

function bytes(...values: number[]): ArrayBuffer {
  return Uint8Array.from(values).buffer;
}

function totpSection(element: HTMLElement): HTMLElement | null {
  return element.querySelector('[data-section="totp"]');
}

describe('the security page of the shell', () => {
  afterEach(() => {
    TestBed.inject(PhxModalService).closeAll();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('enrolment shows the secret and a QR, the confirm shows the recovery codes once', async () => {
    const client = new SecurityClient(
      bootWith(false),
      {
        [TOTP_ENROLL]: ok({ secret: SECRET, uri: URI }),
        [TOTP_CONFIRM]: ok({ recoveryCodes: CODES }),
      },
      { [TOTP_CONFIRM]: bootWith(true) },
    );
    const fixture = await render(client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('view');
    expect(element.querySelector('keel-action')).toBeNull();
    const page = element.querySelector('keel-security');
    expect(page?.getAttribute('data-security')).toBe(TOTP_ENROLL);
    expect(element.querySelector('phx-page-header .title__text')?.textContent).toBe('Security');
    expect(totpSection(element)?.getAttribute('data-enrolled')).toBe('false');
    expect(totpSection(element)?.querySelector('.note')?.textContent).toBe(
      'No second factor is enrolled',
    );
    expect(totpSection(element)?.querySelector('button.disable')).toBeNull();

    click(totpSection(element)?.querySelector('button.enroll') ?? null);
    await settle(fixture);
    expect(client.callsOf(TOTP_ENROLL).map((call) => call.params)).toEqual([{}]);
    const modal = overlay().querySelector<HTMLElement>('phx-modal keel-totp-enroll');
    expect(modal?.getAttribute('data-stage')).toBe('confirm');
    expect(overlay().querySelector('phx-modal .title')?.textContent).toBe('Set up a second factor');
    expect(modal?.querySelector('[data-secret] .value-text')?.textContent?.trim()).toBe(SECRET);
    expect(modal?.querySelector('[data-secret] phx-clipboard button')).not.toBeNull();
    expect(modal?.querySelector('[data-copy="uri"] button')?.getAttribute('aria-label')).toBe(
      'Copy',
    );
    const qr = modal?.querySelector('svg[data-qr]');
    const expected = qrOf(URI);
    expect(qr?.getAttribute('aria-label')).toBe(URI);
    expect(qr?.getAttribute('viewBox')).toBe(viewBoxOf(expected));
    expect(qr?.querySelector('path')?.getAttribute('d')).toBe(expected.path);
    expect(expected.size).toBeGreaterThan(20);
    expect(expected.path).toMatch(/^M0 0h1v1h-1z/);
    expect(modal?.querySelector('[data-recovery]')).toBeNull();

    type(modal?.querySelector('phx-input input') ?? null, '123456');
    submit(modal?.querySelector('form') ?? null);
    await settle(fixture);
    expect(client.callsOf(TOTP_CONFIRM).map((call) => call.params)).toEqual([{ code: '123456' }]);
    expect(modal?.getAttribute('data-stage')).toBe('recovery');
    const listed = [...(modal?.querySelectorAll('[data-recovery] li') ?? [])].map((item) =>
      item.textContent?.trim(),
    );
    expect(listed).toEqual(CODES);
    expect(modal?.querySelector('phx-banner .title')?.textContent).toBe('Recovery codes');
    expect(modal?.querySelector('[data-copy="recovery"] button')).not.toBeNull();
    expect(modal?.querySelector('form')).toBeNull();

    const boots = client.boots;
    click(modal?.querySelector('button.finish') ?? null);
    await settle(fixture);
    await settle(fixture);
    expect(overlay().querySelector('keel-totp-enroll')).toBeNull();
    expect(client.boots).toBe(boots + 1);
    expect(totpSection(element)?.getAttribute('data-enrolled')).toBe('true');
    expect(totpSection(element)?.querySelector('.note')?.textContent).toBe(
      'Asked after every linked service',
    );
    expect(totpSection(element)?.querySelector('button.enroll')).toBeNull();
    expect(document.body.textContent).not.toContain(CODES[0]);
    expect(document.body.textContent).not.toContain(SECRET);
  });

  it('a wrong code stays in the modal with the refusal, and the disable modal posts auth.totp.disable { code }', async () => {
    const client = new SecurityClient(
      bootWith(false),
      {
        [TOTP_ENROLL]: ok({ secret: SECRET, uri: URI }),
        [TOTP_CONFIRM]: refused('auth.error.code', 'code'),
        [TOTP_DISABLE]: [
          refused('auth.error.code'),
          ok({ principal: '01J8A0000000000000000000B1', disabled: true }),
        ],
      },
      { [TOTP_DISABLE]: bootWith(false) },
    );
    const fixture = await render(client);
    const element: HTMLElement = fixture.nativeElement;
    click(totpSection(element)?.querySelector('button.enroll') ?? null);
    await settle(fixture);
    const enroll = overlay().querySelector<HTMLElement>('keel-totp-enroll');
    submit(enroll?.querySelector('form') ?? null);
    await settle(fixture);
    expect(client.callsOf(TOTP_CONFIRM)).toHaveLength(0);
    type(enroll?.querySelector('phx-input input') ?? null, '000000');
    submit(enroll?.querySelector('form') ?? null);
    await settle(fixture);
    expect(client.callsOf(TOTP_CONFIRM)).toHaveLength(1);
    expect(enroll?.getAttribute('data-stage')).toBe('confirm');
    expect(enroll?.querySelector('phx-field-error')?.textContent?.trim()).toBe('The code is wrong');
    TestBed.inject(PhxModalService).closeAll();
    await settle(fixture);
    await settle(fixture);
    expect(overlay().querySelector('keel-totp-enroll')).toBeNull();
    expect(totpSection(element)?.getAttribute('data-enrolled')).toBe('false');

    client.current = bootWith(true);
    await TestBed.inject(KeelBoot).load();
    await settle(fixture);
    expect(totpSection(element)?.getAttribute('data-enrolled')).toBe('true');
    click(totpSection(element)?.querySelector('button.disable') ?? null);
    await settle(fixture);
    const disable = overlay().querySelector<HTMLElement>('phx-modal keel-totp-disable');
    expect(overlay().querySelector('phx-modal .title')?.textContent).toBe(
      'Disable the second factor',
    );
    type(disable?.querySelector('phx-input input') ?? null, '111111');
    submit(disable?.querySelector('form') ?? null);
    await settle(fixture);
    expect(disable?.querySelector('phx-field-error')?.textContent?.trim()).toBe(
      'The code is wrong (request req-refused)',
    );
    expect(overlay().querySelector('keel-totp-disable')).not.toBeNull();

    type(disable?.querySelector('phx-input input') ?? null, '222222');
    submit(disable?.querySelector('form') ?? null);
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(TOTP_DISABLE).map((call) => call.params)).toEqual([
      { code: '111111' },
      { code: '222222' },
    ]);
    expect(overlay().querySelector('keel-totp-disable')).toBeNull();
    expect(totpSection(element)?.getAttribute('data-enrolled')).toBe('false');
  });

  it('closing the password dialog empties its form', async () => {
    const fixture = await render(new SecurityClient(bootWith(false), {}));
    click(row(fixture.nativeElement, 'lock').querySelector('button.change'));
    await settle(fixture);
    await settle(fixture);
    const element = overlay().querySelector<HTMLElement>('keel-password-change');
    if (element === null) {
      throw new Error('no password dialog');
    }
    const change = getDebugNode(element)?.componentInstance as KeelPasswordChangeComponent;
    const state = change.password();
    if (state.phase !== 'ready') {
      throw new Error('the password form is not ready');
    }
    for (const input of element.querySelectorAll('phx-password input')) {
      type(input, 'correct-horse-battery');
    }
    expect(Object.values(state.form.group.getRawValue())).toContain('correct-horse-battery');
    TestBed.inject(PhxModalService).closeAll();
    expect(Object.values(state.form.group.getRawValue())).not.toContain('correct-horse-battery');
  });

  it('the password dialog posts auth.password.set { current, password } without the principal field and closes', async () => {
    const client = new SecurityClient(bootWith(false), {
      [PASSWORD_SET]: [
        refused('auth.error.current_required', 'current'),
        ok({ principal: '01J8A0000000000000000000B1' }, 'req-changed'),
      ],
      [AUTH_IDENTITY_OVERVIEW]: [
        overview(),
        overview({ password: { set: true, changedAt: '2026-12-25T10:00:00Z' } }),
      ],
    });
    const fixture = await render(client);
    const element: HTMLElement = fixture.nativeElement;
    expect(row(element, 'lock').querySelector('.name')?.textContent).toBe('Password');
    expect(row(element, 'lock').querySelector('.note')?.textContent).toBe('Changed Dec 24, 2026');
    click(row(element, 'lock').querySelector('button.change'));
    await settle(fixture);
    await settle(fixture);
    const form = overlay().querySelector<HTMLElement>('phx-modal keel-password-change');
    expect(overlay().querySelector('phx-modal .title')?.textContent).toBe('Change password');
    expect(form?.getAttribute('data-password')).toBe('ready');
    const labels = [...(form?.querySelectorAll('phx-form-row .label__text') ?? [])].map(
      (label) => label.textContent,
    );
    expect(labels).toEqual(['Current password', 'New password']);
    expect(ownPasswordDescriptor(PASSWORD).ui?.pages).toEqual([
      { id: 'main', fields: ['current', 'password'] },
    ]);

    const inputs = form?.querySelectorAll('phx-password input') ?? [];
    type(inputs[1] ?? null, 'correct-horse-battery');
    click(form?.querySelector('button.save') ?? null);
    await settle(fixture);
    expect(form?.querySelector('phx-field-error')?.textContent?.trim()).toBe(
      'The current password is required',
    );

    type(inputs[0] ?? null, 'old-password');
    click(form?.querySelector('button.save') ?? null);
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(PASSWORD_SET).map((call) => call.params)).toEqual([
      { current: null, password: 'correct-horse-battery' },
      { current: 'old-password', password: 'correct-horse-battery' },
    ]);
    expect(overlay().querySelector('phx-toast')?.textContent).toContain(
      'Change password completed',
    );
    expect(overlay().querySelector('keel-password-change')).toBeNull();
    expect(row(element, 'lock').querySelector('.note')?.textContent).toBe('Changed Dec 25, 2026');
  });

  it('the address panel shows the state of the address, posts auth.address.set { value, current } and says a confirmation mail is on its way', async () => {
    const pending = { ...NO_ADDRESS, value: 'res1@example.org' };
    const client = new SecurityClient(bootWith(false), {
      [ADDRESS_GET]: [ok(NO_ADDRESS), ok(pending)],
      [ADDRESS_SET]: [
        refused('auth.error.current_required', 'current'),
        ok(pending, 'req-address'),
      ],
    });
    const fixture = await render(client);
    const element: HTMLElement = fixture.nativeElement;
    const toasts = TestBed.inject(PhxToastService);
    const success = jest.spyOn(toasts, 'success');
    const panel = element.querySelector('keel-security-address');
    expect(panel?.getAttribute('data-address')).toBe('ready');
    const section = (): Element | null => element.querySelector('[data-section="address"]');
    expect(section()?.querySelector('.title')?.textContent).toBe('Email address');
    expect(section()?.querySelector('.description')?.textContent).toBe(
      'No address is set, so the password cannot be reset by mail',
    );
    const labels = [...(section()?.querySelectorAll('phx-form-row .label__text') ?? [])].map(
      (label) => label.textContent,
    );
    expect(labels).toEqual(['Email address', 'Current password']);
    expect(ownAddressDescriptor(ADDRESS).ui?.pages).toEqual([
      { id: 'main', fields: ['value', 'current'] },
    ]);

    type(section()?.querySelector('phx-input input') ?? null, 'res1@example.org');
    click(section()?.querySelector('button.save') ?? null);
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(ADDRESS_SET).map((call) => call.params)).toEqual([
      { value: 'res1@example.org', current: null },
    ]);
    expect(section()?.querySelector('phx-field-error')?.textContent?.trim()).toBe(
      'The current password is required',
    );
    expect(success).not.toHaveBeenCalled();

    type(section()?.querySelector('phx-password input') ?? null, 'old-password');
    click(section()?.querySelector('button.save') ?? null);
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(ADDRESS_SET).map((call) => call.params)).toEqual([
      { value: 'res1@example.org', current: null },
      { value: 'res1@example.org', current: 'old-password' },
    ]);
    expect(success).toHaveBeenCalledWith('A confirmation mail is on its way to res1@example.org');
    expect(section()?.querySelector('.description')?.textContent).toBe(
      'res1@example.org waits for confirmation: open the link in the mail sent to it',
    );
    expect(panel?.getAttribute('data-verified')).toBe('false');
  });

  it('frontend/apps/shell/views.json names exactly the views the shell registers', () => {
    const listed = JSON.parse(readFileSync(VIEWS, 'utf8')) as string[];
    expect(listed).toEqual(SHELL_VIEWS.map((view) => view.func));
    expect(listed).toEqual([
      'settings.set',
      'auth.totp.enroll',
      'auth.method.create',
      'auth.method.update',
      'auth.assistant.list',
      'auth.assistant.create',
    ]);
    TestBed.configureTestingModule({ providers: [provideKeelShellViews()] });
    const views = TestBed.runInInjectionContext(injectKeelViews);
    expect(views.map((view) => view.func)).toEqual(listed);
    expect(views.map((view) => view.component)).toEqual([
      KeelSettingsValueComponent,
      KeelSecurityComponent,
      KeelMethodFormComponent,
      KeelMethodFormComponent,
      KeelAssistantListComponent,
      KeelAssistantFormComponent,
    ]);
  });

  it('the user menu reaches the security page through the routes of the shell', async () => {
    const client = new SecurityClient(bootWith(false), {});
    TestBed.configureTestingModule({
      providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
    });
    const harness = await RouterTestingHarness.create();
    await harness.navigateByUrl('/f/keel.account.list');
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    click(element.querySelector('phx-rail-item[data-rail="user"] button'));
    await settle(harness.fixture);
    const item = [...overlay().querySelectorAll<HTMLElement>('phx-dropdown-item')].find((entry) =>
      entry.textContent?.includes('Security'),
    );
    click(item ?? null);
    await settle(harness.fixture);
    await settle(harness.fixture);
    expect(TestBed.inject(Router).url).toBe(`/f/${TOTP_ENROLL}`);
    expect(element.querySelector('keel-screen')?.getAttribute('data-phase')).toBe('view');
    expect(element.querySelector('keel-security')).not.toBeNull();
  });

  it('the tab of the security page is titled Security, not by its function', async () => {
    const client = new SecurityClient(bootWith(false), {});
    TestBed.configureTestingModule({
      providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
    });
    const harness = await RouterTestingHarness.create();
    await harness.navigateByUrl(`/f/${TOTP_ENROLL}`);
    await settle(harness.fixture);
    await settle(harness.fixture);
    const tab = TestBed.inject(PhxTabsService)
      .tabs()
      .find((entry) => entry.id === `/f/${TOTP_ENROLL}`);
    expect(tab?.label).toBe('Security');
  });
});

describe('the ways to sign in of the login itself', () => {
  const leave = jest.fn();
  const make = jest.fn();

  function open(client: SecurityClient): Promise<ComponentFixture<KeelScreenComponent>> {
    TestBed.overrideProvider(KEEL_OPEN_EXTERNAL, { useValue: leave });
    TestBed.overrideProvider(KEEL_PAGE_ADDRESS, {
      useValue: { origin: 'https://panel.example.com', hostname: 'panel.example.com' },
    });
    return render(client);
  }

  async function send(
    fixture: ComponentFixture<unknown>,
    password: string,
    code: string | null = null,
  ): Promise<void> {
    type(dialog().querySelector('phx-password input'), password);
    if (code !== null) {
      type(dialog().querySelector('input[autocomplete="one-time-code"]'), code);
    }
    submit(dialog().querySelector('form'));
    await settle(fixture);
    await settle(fixture);
  }

  function begun(): Envelope {
    return ok({
      challenge: '-_8',
      rpId: 'panel.example.com',
      rpName: 'panel.example.com',
      user: { id: 'AQI', name: 'res1' },
      algorithms: [-7, -257],
      exclude: ['AwQ'],
      timeout: 300_000,
    });
  }

  function started(url: string): Envelope {
    return ok({ url, state: 'st_1', binder: 'bi_1', expiresAt: '2001-01-01T00:00:00Z' });
  }

  beforeEach(() => {
    localStorage.clear();
    leave.mockReset();
    make.mockReset();
    Object.defineProperty(window, 'PublicKeyCredential', { configurable: true, value: jest.fn() });
    Object.defineProperty(window, 'AuthenticatorAttestationResponse', {
      configurable: true,
      value: jest.fn(),
    });
    AuthenticatorAttestationResponse.prototype.getAuthenticatorData = () => bytes();
    Object.defineProperty(navigator, 'credentials', {
      configurable: true,
      value: { create: make },
    });
  });

  afterEach(() => {
    TestBed.inject(PhxModalService).closeAll();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    Reflect.deleteProperty(window, 'PublicKeyCredential');
    Reflect.deleteProperty(window, 'AuthenticatorAttestationResponse');
    Reflect.deleteProperty(navigator, 'credentials');
  });

  it('the rows keep the order of the server, a label is text, and a disabled service shows only while linked', async () => {
    const client = new SecurityClient(bootWith(false), {
      [AUTH_IDENTITY_OVERVIEW]: overview({ methods: [SSO, GITHUB, APPLE, GOOGLE] }),
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    const rows = [...element.querySelectorAll('[data-section="ways"] [data-row]')].map((entry) => [
      entry.getAttribute('data-row'),
      entry.querySelector('.name')?.textContent,
      entry.querySelector('.note')?.textContent ?? null,
      entry.querySelector('.action button')?.textContent?.trim() ?? null,
    ]);
    expect(rows).toEqual([
      ['lock', 'Password', 'Changed Dec 24, 2026', 'Change'],
      ['passkey', 'Passkeys', null, 'Add'],
      ['oidc', 'Example SSO', 'Linked Dec 24, 2026', 'Unlink'],
      ['github', 'GitHub', 'Not linked', 'Link'],
      ['google', 'Google', '<img src=x onerror=alert(1)>, linked Dec 24, 2026', 'Unlink'],
    ]);
    expect(element.querySelector('img')).toBeNull();
  });

  it.each([
    ['a foreign session', { editable: false }, 'Changed Dec 24, 2026', true],
    ['a login without a password', { password: { set: false } }, 'Set by an administrator', false],
  ])('%s may change neither services nor passkeys', async (_case, change, note, told) => {
    const client = new SecurityClient(bootWith(false), {
      [AUTH_IDENTITY_OVERVIEW]: overview({
        passkeys: { offered: true, items: [LAPTOP] },
        ...change,
      }),
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    expect(row(element, 'lock').querySelector('.note')?.textContent).toBe(note);
    expect(element.querySelector('[data-section="ways"] phx-banner') !== null).toBe(told);
    for (const kind of ['passkey', 'google', 'github']) {
      expect(row(element, kind).querySelector('button')).toBeNull();
    }
    expect(row(element, 'lock').querySelector('button') !== null).toBe(told);
  });

  it('the row of the second factor names the linked services that are trusted without a code', async () => {
    const client = new SecurityClient(bootWith(true), {
      [AUTH_IDENTITY_OVERVIEW]: overview({ methods: [GOOGLE, SSO, { ...GITHUB, trusted: true }] }),
    });
    const fixture = await open(client);
    expect(totpSection(fixture.nativeElement)?.querySelector('.note')?.textContent).toBe(
      'Asked after every linked service except Example SSO',
    );
  });

  it('linking needs the password and the code, keeps the dialog on a refusal and leaves with an attempt of its own', async () => {
    const client = new SecurityClient(bootWith(true), {
      [AUTH_IDENTITY_LINK]: [
        refused('auth.error.credentials'),
        refused('auth.error.code', 'code'),
        started('https://github.example.com/authorize?state=st_1'),
      ],
    });
    const fixture = await open(client);
    click(row(fixture.nativeElement, 'github').querySelector('button.link'));
    await settle(fixture);
    submit(dialog().querySelector('form'));
    await settle(fixture);
    await send(fixture, 'old-password');
    expect(client.callsOf(AUTH_IDENTITY_LINK)).toHaveLength(0);

    await send(fixture, 'old-password', '000000');
    expect(dialog().querySelector('phx-password phx-field-error')?.textContent).toContain(
      'The login or the password is wrong',
    );
    await send(fixture, 'old-password', '000001');
    expect(dialog().querySelector('phx-input phx-field-error')?.textContent?.trim()).toBe(
      'The code is wrong',
    );
    expect(leave).not.toHaveBeenCalled();

    const timers = jest.spyOn(window, 'setTimeout');
    const before = Date.now();
    await send(fixture, 'old-password', '123456');
    expect(client.callsOf(AUTH_IDENTITY_LINK).at(-1)?.params).toEqual({
      method: 'm-github',
      current: 'old-password',
      code: '123456',
    });
    expect(overlay().querySelector('keel-owner-confirm')).toBeNull();
    expect(leave).toHaveBeenCalledWith('https://github.example.com/authorize?state=st_1');
    const { until, ...attempt } = JSON.parse(
      localStorage.getItem(`${ATTEMPT_PREFIX}st_1`) ?? '{}',
    ) as Record<string, unknown>;
    expect(attempt).toEqual({
      binder: 'bi_1',
      purpose: 'link',
      method: 'm-github',
      returnTo: `/f/${TOTP_ENROLL}`,
    });
    expect(until).toBeGreaterThanOrEqual(before + ATTEMPT_LIFETIME_MS);

    const linking = row(fixture.nativeElement, 'github').querySelector('button.link');
    fixture.detectChanges();
    expect(linking?.getAttribute('aria-busy')).toBe('true');
    const patience = timers.mock.calls.find(([, delay]) => delay === LEAVE_PATIENCE_MS);
    (patience?.[0] as () => void)();
    fixture.detectChanges();
    expect(linking?.getAttribute('aria-busy')).toBeNull();
    timers.mockRestore();
  });

  it('at another address linking and adding a passkey lead to the security page of the installation, and unlinking stays', async () => {
    const elsewhere = { address: 'https://keel.example.com:8443' };
    const client = new SecurityClient(bootWith(false), {
      [AUTH_IDENTITY_OVERVIEW]: [
        overview({ ...elsewhere, passkeys: { offered: true, items: [LAPTOP] } }),
        overview({ ...elsewhere, methods: [{ ...GOOGLE, identity: null }, GITHUB] }),
      ],
      [AUTH_IDENTITY_UNLINK]: ok({ removed: 1 }),
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    const home = `https://keel.example.com:8443/f/${TOTP_ENROLL}`;
    for (const [kind, act, label] of [
      ['passkey', 'add', 'Add another'],
      ['github', 'link', 'Link'],
    ]) {
      const away = row(element, kind).querySelector(`.action a.${act}`);
      expect(away?.textContent?.trim()).toBe(label);
      expect(away?.getAttribute('href')).toBe(home);
      expect(row(element, kind).querySelector(`button.${act}`)).toBeNull();
      away?.addEventListener('click', (event) => event.preventDefault());
      click(away);
      await settle(fixture);
    }
    expect(document.querySelector('keel-owner-confirm')).toBeNull();
    expect(client.callsOf(AUTH_IDENTITY_LINK)).toHaveLength(0);
    expect(client.callsOf(AUTH_PASSKEY_BEGIN)).toHaveLength(0);
    expect(row(element, 'lock').querySelector('button.change')).not.toBeNull();
    expect(element.querySelector('[data-passkey="k-1"] button.remove')).not.toBeNull();

    click(row(element, 'google').querySelector('button.unlink'));
    await settle(fixture);
    answerConfirm('Unlink');
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(AUTH_IDENTITY_UNLINK)).toHaveLength(1);
    expect(document.activeElement).toBe(row(element, 'google').querySelector('a.link'));
  });

  it.each([
    ['its own address', 'https://panel.example.com'],
    ['a script address', 'javascript:alert(1)'],
  ])(
    '%s from the server leaves linking and adding a passkey on the page',
    async (_case, address) => {
      const client = new SecurityClient(bootWith(false), {
        [AUTH_IDENTITY_OVERVIEW]: overview({ address }),
      });
      const fixture = await open(client);
      const element: HTMLElement = fixture.nativeElement;
      expect(element.querySelector('[data-section="ways"] a')).toBeNull();
      for (const act of ['button.link', 'button.add']) {
        click(element.querySelector(act));
        await settle(fixture);
        expect(dialog()).not.toBeNull();
        TestBed.inject(PhxModalService).closeAll();
        await settle(fixture);
      }
    },
  );

  it('an address that is not https is refused in the dialog and nothing is kept', async () => {
    const client = new SecurityClient(bootWith(false), {
      [AUTH_IDENTITY_LINK]: started('javascript:alert(1)'),
    });
    const fixture = await open(client);
    click(row(fixture.nativeElement, 'github').querySelector('button.link'));
    await settle(fixture);
    await send(fixture, 'old-password');
    expect(dialog().querySelector('phx-banner')?.textContent).toContain(
      'The request failed; try again',
    );
    expect(leave).not.toHaveBeenCalled();
    expect(localStorage).toHaveLength(0);
  });

  it('closing the dialog empties the form and drops the answer that was on its way', async () => {
    const client = new SecurityClient(bootWith(true), {
      [AUTH_IDENTITY_LINK]: started('https://github.example.com/authorize'),
    });
    const fixture = await open(client);
    click(row(fixture.nativeElement, 'github').querySelector('button.link'));
    await settle(fixture);
    const component = getDebugNode(dialog())?.componentInstance as KeelOwnerConfirmComponent;
    type(dialog().querySelector('phx-password input'), 'old-password');
    type(dialog().querySelector('input[autocomplete="one-time-code"]'), '123456');
    expect(component.form.getRawValue()).toMatchObject({ current: 'old-password', code: '123456' });
    submit(dialog().querySelector('form'));
    TestBed.inject(PhxModalService).closeAll();
    expect(component.form.getRawValue()).toEqual({ name: '', current: '', code: '' });
    await settle(fixture);
    await settle(fixture);
    expect(leave).not.toHaveBeenCalled();
    expect(localStorage).toHaveLength(0);
  });

  it('the return from a service is announced once', async () => {
    const success = jest.spyOn(PhxToastService.prototype, 'success').mockReturnThis();
    const state = new KeelSignInState();
    state.leaveLinked({ name: 'GitHub', label: 'octocat' });
    TestBed.overrideProvider(KeelSignInState, { useValue: state });
    await open(new SecurityClient(bootWith(false), {}));
    expect(success.mock.calls).toEqual([['GitHub (octocat) is linked']]);
    expect(state.takeLinked()).toBeNull();
    success.mockRestore();
  });

  it('unlinking and removing a passkey ask first and read the ways again', async () => {
    const client = new SecurityClient(bootWith(false), {
      [AUTH_IDENTITY_OVERVIEW]: [
        overview({ passkeys: { offered: false, items: [LAPTOP, OLD_KEY] } }),
        overview({
          passkeys: { offered: false, items: [LAPTOP, OLD_KEY] },
          methods: [{ ...GOOGLE, identity: null }],
        }),
        overview({ passkeys: { offered: false, items: [LAPTOP] } }),
      ],
      [AUTH_IDENTITY_UNLINK]: ok({ removed: 1 }),
      [AUTH_PASSKEY_DELETE]: ok({ deleted: true }),
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    const keys = (): (string | undefined)[] =>
      [...row(element, 'passkey').querySelectorAll('.key__text')].map((key) =>
        key.textContent?.trim(),
      );
    expect(keys()).toEqual([
      'MacBook Pro, added Dec 24, 2026',
      'Old key, added for another address',
    ]);
    expect(row(element, 'passkey').querySelector('button.add')).toBeNull();

    click(row(element, 'google').querySelector('button.unlink'));
    await settle(fixture);
    expect(overlay().querySelector('phx-confirm')?.textContent).toContain(
      'Sessions opened this way are closed and API tokens created from them stop working.',
    );
    expect(client.callsOf(AUTH_IDENTITY_UNLINK)).toHaveLength(0);
    answerConfirm('Unlink');
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(AUTH_IDENTITY_UNLINK).map((call) => call.params)).toEqual([
      { id: 'i-google' },
    ]);
    expect(row(element, 'google').querySelector('.note')?.textContent).toBe('Not linked');
    const link = row(element, 'google').querySelector('button.link');
    expect(document.activeElement).toBe(link);
    expect(document.getElementById(link?.getAttribute('aria-describedby') ?? '')?.textContent).toBe(
      'Google',
    );

    click(element.querySelector('[data-passkey="k-2"] button.remove'));
    await settle(fixture);
    expect(overlay().querySelector('phx-confirm')?.textContent).toContain(
      'Old key, added Dec 24, 2026',
    );
    expect(client.callsOf(AUTH_PASSKEY_DELETE)).toHaveLength(0);
    answerConfirm('Remove');
    await settle(fixture);
    await settle(fixture);
    expect(client.callsOf(AUTH_PASSKEY_DELETE).map((call) => call.params)).toEqual([{ id: 'k-2' }]);
    expect(keys()).toEqual(['MacBook Pro, added Dec 24, 2026']);
  });

  it('a passkey is made for this login only, sent as base64url, and a closed prompt is no error', async () => {
    const client = new SecurityClient(bootWith(false), {
      [AUTH_PASSKEY_BEGIN]: begun(),
      [AUTH_PASSKEY_ADD]: ok({ id: 'k-1', name: 'My key' }),
      [AUTH_IDENTITY_OVERVIEW]: [
        overview(),
        overview({ passkeys: { offered: true, items: [LAPTOP] } }),
      ],
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    make
      .mockRejectedValueOnce(new DOMException('there', 'InvalidStateError'))
      .mockRejectedValueOnce(new DOMException('closed', 'NotAllowedError'))
      .mockResolvedValueOnce({
        rawId: bytes(251, 255),
        response: { clientDataJSON: bytes(1), getAuthenticatorData: () => bytes(255, 254) },
      });

    click(row(element, 'passkey').querySelector('button.add'));
    await settle(fixture);
    await send(fixture, 'old-password');
    expect(dialog().querySelector('phx-banner')?.textContent).toContain(
      'This passkey is already added',
    );
    await send(fixture, 'old-password');
    expect(overlay().querySelector('keel-owner-confirm')).toBeNull();
    expect(overlay().querySelector('phx-toast')).toBeNull();
    expect(client.callsOf(AUTH_PASSKEY_ADD)).toHaveLength(0);

    click(row(element, 'passkey').querySelector('button.add'));
    await settle(fixture);
    type(dialog().querySelector('phx-input input'), ' My key ');
    await send(fixture, 'old-password');
    const { publicKey } = make.mock.lastCall[0] as CredentialCreationOptions;
    expect(publicKey).toMatchObject({
      rp: { id: 'panel.example.com', name: 'panel.example.com' },
      user: { name: 'res1' },
      pubKeyCredParams: [
        { type: 'public-key', alg: -7 },
        { type: 'public-key', alg: -257 },
      ],
      authenticatorSelection: { residentKey: 'required', userVerification: 'required' },
      attestation: 'none',
      timeout: 300_000,
    });
    expect([...(publicKey?.challenge as Uint8Array)]).toEqual([251, 255]);
    expect([...(publicKey?.excludeCredentials?.[0].id as Uint8Array)]).toEqual([3, 4]);
    expect(client.callsOf(AUTH_PASSKEY_BEGIN).at(-1)?.params).toEqual({ current: 'old-password' });
    expect(client.callsOf(AUTH_PASSKEY_ADD).map((call) => call.params)).toEqual([
      { name: 'My key', id: '-_8', clientData: 'AQ', authenticatorData: '__4' },
    ]);
    expect(row(element, 'passkey').querySelector('button.add')?.textContent?.trim()).toBe(
      'Add another',
    );
  });

  it('a code the server took is not sent again when the browser refuses the passkey', async () => {
    const client = new SecurityClient(bootWith(true), { [AUTH_PASSKEY_BEGIN]: begun() });
    const fixture = await open(client);
    make.mockRejectedValue(new DOMException('there', 'InvalidStateError'));
    click(row(fixture.nativeElement, 'passkey').querySelector('button.add'));
    await settle(fixture);
    await send(fixture, 'old-password', '123456');
    expect(dialog().querySelector('phx-banner')?.textContent).toContain(
      'This passkey is already added',
    );
    submit(dialog().querySelector('form'));
    await settle(fixture);
    expect(client.callsOf(AUTH_PASSKEY_BEGIN)).toHaveLength(1);
    type(dialog().querySelector('input[autocomplete="one-time-code"]'), '654321');
    submit(dialog().querySelector('form'));
    await settle(fixture);
    expect(client.callsOf(AUTH_PASSKEY_BEGIN).at(-1)?.params).toEqual({
      current: 'old-password',
      code: '654321',
    });
  });

  it('closing the dialog aborts the prompt of the browser and adds nothing', async () => {
    const client = new SecurityClient(bootWith(false), { [AUTH_PASSKEY_BEGIN]: begun() });
    const fixture = await open(client);
    make.mockImplementation(
      ({ signal }: CredentialCreationOptions) =>
        new Promise((_, reject) => {
          signal?.addEventListener('abort', () => reject(new DOMException('gone', 'AbortError')));
        }),
    );
    click(row(fixture.nativeElement, 'passkey').querySelector('button.add'));
    await settle(fixture);
    await send(fixture, 'old-password');
    const { signal } = make.mock.lastCall[0] as CredentialCreationOptions;
    expect(signal?.aborted).toBe(false);
    fixture.destroy();
    expect(overlay().querySelector('keel-owner-confirm')).toBeNull();
    expect(signal?.aborted).toBe(true);
    await new Promise((done) => setTimeout(done, 0));
    expect(client.callsOf(AUTH_PASSKEY_ADD)).toHaveLength(0);
    expect(overlay().querySelector('phx-toast')).toBeNull();
  });

  it('a browser that cannot show what it made is not asked to make a passkey', async () => {
    Reflect.deleteProperty(AuthenticatorAttestationResponse.prototype, 'getAuthenticatorData');
    const client = new SecurityClient(bootWith(false), { [AUTH_PASSKEY_BEGIN]: begun() });
    const fixture = await open(client);
    click(row(fixture.nativeElement, 'passkey').querySelector('button.add'));
    await settle(fixture);
    await send(fixture, 'old-password');
    expect(make).not.toHaveBeenCalled();
    expect(dialog().querySelector('phx-banner')?.textContent).toContain('not supported');
  });

  it('a failed reading offers a retry and leaves the second factor and the address alone', async () => {
    const client = new SecurityClient(bootWith(true), {
      [AUTH_IDENTITY_OVERVIEW]: [refused('keel.error.forbidden'), overview()],
    });
    const fixture = await open(client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('[data-section="ways"] phx-error')?.textContent).toContain(
      'You are not allowed to do this',
    );
    expect(totpSection(element)?.querySelector('button.disable')).not.toBeNull();
    expect(totpSection(element)?.querySelector('.note')).toBeNull();
    expect(element.querySelector('[data-address="ready"]')).not.toBeNull();
    click(element.querySelector('[data-section="ways"] phx-error button'));
    await settle(fixture);
    expect(row(element, 'google')).not.toBeNull();
  });
});
