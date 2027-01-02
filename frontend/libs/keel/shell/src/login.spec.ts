import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { Component } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import {
  AUTH_LOGOUT,
  AUTH_METHOD_OFFERED,
  AUTH_PASSKEY_VERIFY,
  AUTH_PROVIDER_FINISH,
  AUTH_PROVIDER_START,
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  type Fetched,
  type SignInMethod,
} from '@globalart/keel/client';
import type { Boot, Envelope, ErrorCode, MetaActor, MetaPrincipal } from '@globalart/keel/meta';
import { KEEL_OPEN_EXTERNAL, provideKeelViews } from '@globalart/keel/renderer';
import {
  ATTEMPT_PREFIX,
  KEEL_PAGE_ADDRESS,
  KeelShellComponent,
  LEAVE_PATIENCE_MS,
  keelProviders,
  type KeelProduct,
  type PageAddress,
  type SignInAttempt,
} from '@globalart/keel/shell';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { map, mergeMap, throwError, timer, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const TAG_CLOUD = 'note.tag.list';
const SCREEN = `/f/${TAG_CLOUD}`;
const ENCODED_SCREEN = encodeURIComponent(SCREEN);

const PRINCIPAL: MetaPrincipal = {
  id: '01J9Q3W6B1R8N5X2K4T7M0V9A1',
  login: 'alice',
  level: 'user',
  account: '01J8A0000000000000000000A1',
  actor: null,
};

const MESSAGES = {
  keel: {
    brand: 'Keel',
    action: { back: 'Back' },
    error: { unauthenticated: 'Sign in to continue' },
    shell: {
      boot_failed: 'The installation did not answer; reload the page',
      restart: { lost: 'No connection to Keel' },
      login: {
        title: 'Sign in',
        login: 'Login',
        password: 'Password',
        submit: 'Sign in',
        code: 'Code',
        code_hint: 'Enter the code from your authenticator app, or a recovery code',
        verify: 'Verify',
        key: 'Signing in with the login key',
        key_failed: 'The login key was not accepted',
        failed: 'Sign-in failed',
        forgot: 'Forgot the password?',
        or: 'or',
        continue: 'Continue with {name}',
        passkey: 'Use a passkey',
        remember: 'Keep me signed in on this device',
        remember_hint: 'For {days} days after the last visit',
        switch_title: 'Sign in as {login}?',
        switch_text: 'You are signed in as {current}. This session will end.',
        switch_stay: 'Stay',
        link_dead: 'This link no longer works',
        signed_in_as: 'You are signed in as {login}.',
        go_on: 'Continue',
      },
    },
  },
  auth: {
    error: {
      credentials: 'The login or the password is wrong',
      locked:
        'Too many failed attempts. Try again later or ask an administrator to unlock the login.',
      code: 'The code is wrong',
      key: 'The login key is not valid; it may have been used or expired',
      key_other: 'You are signed in as somebody else',
      method_unknown: 'The method {method} is not offered',
    },
  },
};

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

function demoBoot(): Boot {
  const boot: Boot = { ...load<Boot>('boot-none.json'), dashboard: [] };
  boot.products = [
    {
      id: 'demo',
      name: 'product.demo.brand',
      brand: { name: 'product.demo.brand', hue: 150, chroma: 0.1 },
    },
  ];
  boot.menu.unshift({
    id: 'demo',
    product: 'demo',
    label: 'menu.demo',
    icon: 'tag',
    items: [{ path: 'demo/tags', label: 'note.tag.list.title', func: TAG_CLOUD, icon: 'tag' }],
  });
  boot.views = [TAG_CLOUD];
  return boot;
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-login', principal: PRINCIPAL } };
}

function refused(key: string, code: ErrorCode = 'unauthenticated'): Envelope {
  return { ok: false, error: { code, key, requestId: 'req-refused' } };
}

function keyOther(params: Record<string, unknown>): Envelope {
  return {
    ok: false,
    error: { code: 'conflict', key: 'auth.error.key_other', params, requestId: 'req-other' },
  };
}

function offline(): Observable<never> {
  return timer(0).pipe(mergeMap(() => throwError(() => new Error('offline'))));
}

@Component({ selector: 'keel-test-tag-cloud', template: '<p class="cloud"></p>' })
class TagCloudComponent {}

const DEMO: KeelProduct = {
  id: 'demo',
  load: async () => provideKeelViews([{ func: TAG_CLOUD, component: TagCloudComponent }]),
};

class ExpiringClient extends KeelMockClient {
  expired = false;

  override boot(): Observable<Fetched<Boot> | null> {
    return super
      .boot()
      .pipe(
        map((fetched) =>
          fetched === null || !this.expired
            ? fetched
            : { body: { ...fetched.body, principal: null }, etag: null },
        ),
      );
  }

  override expire(): void {
    this.expired = true;
    super.expire();
  }
}

function configure(
  answers: Record<string, Envelope | Envelope[]>,
  boot: Boot = demoBoot(),
): ExpiringClient {
  const client = new ExpiringClient({
    boot,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers,
  });
  TestBed.configureTestingModule({
    providers: [
      ...keelProviders({ products: [DEMO] }),
      { provide: KeelClient, useValue: client },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  return client;
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

function type(root: Element, selector: string, value: string): void {
  const input = root.querySelector<HTMLInputElement>(selector);
  if (input === null) {
    throw new Error(`no input matches ${selector}`);
  }
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

function submit(root: Element, step: string): void {
  const form = root.querySelector<HTMLFormElement>(`form[data-step="${step}"]`);
  if (form === null) {
    throw new Error(`the ${step} step is not shown`);
  }
  form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
}

function banner(root: Element): { title: string | null; text: string | null } {
  const shown = root.querySelector('phx-banner');
  return {
    title: shown?.querySelector('.title')?.textContent?.trim() ?? null,
    text: shown?.querySelector('.text')?.textContent?.trim() ?? null,
  };
}

const KEY_PAGE = '/login?key=kok_01J9';
const OTHER = keyOther({ login: 'alice', current: 'owner', holder: 'p-owner' });

function shownStep(root: Element): string | null {
  return root.querySelector('keel-login')?.getAttribute('data-step') ?? null;
}

function said(root: Element): (string | null)[] {
  return ['phx-logon .title', '.about'].map(
    (selector) => root.querySelector(selector)?.textContent?.trim() ?? null,
  );
}

function choice(root: Element, action: string): HTMLButtonElement {
  const button = root.querySelector<HTMLButtonElement>(`button[data-action="${action}"]`);
  if (button === null) {
    throw new Error(`no button for ${action}`);
  }
  return button;
}

async function choose(harness: RouterTestingHarness, action: string): Promise<void> {
  choice(harness.fixture.nativeElement, action).click();
  await settle(harness.fixture);
}

describe('the login page', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('the password step posts auth.login, a totp answer opens the code step, which posts auth.totp.verify with the challenge, and returnTo is honoured', async () => {
    const client = configure({
      'auth.login': [
        refused('auth.error.credentials'),
        ok({ state: 'totp', challenge: 'ch_01J9' }),
      ],
      'auth.totp.verify': [
        refused('auth.error.code'),
        ok({ state: 'authenticated', principal: PRINCIPAL }),
      ],
    });
    const harness = await RouterTestingHarness.create(`/login?returnTo=${ENCODED_SCREEN}`);
    const router = TestBed.inject(Router);
    const element: HTMLElement = harness.fixture.nativeElement;
    const login = element.querySelector('keel-login');
    expect(login?.getAttribute('data-step')).toBe('password');
    expect(element.querySelector('phx-logon .title')?.textContent).toBe('Sign in');
    expect(element.querySelector('.brand')?.textContent).toBe('Keel');

    submit(element, 'password');
    await settle(harness.fixture);
    expect(client.callsOf('auth.login')).toHaveLength(0);

    type(element, 'form[data-step="password"] phx-input input', 'alice');
    type(element, 'form[data-step="password"] phx-password input', 'wrong');
    submit(element, 'password');
    await settle(harness.fixture);
    expect(client.callsOf('auth.login').map((call) => call.params)).toEqual([
      { login: 'alice', password: 'wrong' },
    ]);
    expect(login?.getAttribute('data-step')).toBe('password');
    expect(banner(element)).toEqual({ title: null, text: 'The login or the password is wrong' });
    expect(router.url).toBe(`/login?returnTo=${ENCODED_SCREEN}`);

    type(element, 'form[data-step="password"] phx-password input', 'pa55');
    submit(element, 'password');
    await settle(harness.fixture);
    expect(client.callsOf('auth.login')).toHaveLength(2);
    expect(login?.getAttribute('data-step')).toBe('code');
    expect(element.querySelector('phx-banner')).toBeNull();
    expect(element.querySelector('form[data-step="code"] .hint')?.textContent?.trim()).toBe(
      'Enter the code from your authenticator app, or a recovery code',
    );
    expect(element.querySelector('.back')?.textContent?.trim()).toBe('Back');

    type(element, 'form[data-step="code"] phx-input input', '000000');
    submit(element, 'code');
    await settle(harness.fixture);
    expect(client.callsOf('auth.totp.verify').map((call) => call.params)).toEqual([
      { challenge: 'ch_01J9', code: '000000' },
    ]);
    expect(banner(element).text).toBe('The code is wrong');

    type(element, 'form[data-step="code"] phx-input input', 'rc-recovery-1');
    submit(element, 'code');
    await settle(harness.fixture);
    expect(client.callsOf('auth.totp.verify')[1].params).toEqual({
      challenge: 'ch_01J9',
      code: 'rc-recovery-1',
    });
    expect(router.url).toBe(SCREEN);
    expect(element.querySelector('keel-test-tag-cloud')).not.toBeNull();
    expect(TestBed.inject(KeelBoot).principal()?.login).toBe('owner');
  });

  it('the back link of the code step returns to the password step', async () => {
    configure({ 'auth.login': ok({ state: 'totp', challenge: 'ch_01J9' }) });
    const harness = await RouterTestingHarness.create('/login');
    const element: HTMLElement = harness.fixture.nativeElement;
    type(element, 'form[data-step="password"] phx-input input', 'alice');
    type(element, 'form[data-step="password"] phx-password input', 'pa55');
    submit(element, 'password');
    await settle(harness.fixture);
    expect(element.querySelector('keel-login')?.getAttribute('data-step')).toBe('code');
    element.querySelector<HTMLButtonElement>('.back')?.click();
    await settle(harness.fixture);
    expect(element.querySelector('keel-login')?.getAttribute('data-step')).toBe('password');
    expect(element.querySelector<HTMLInputElement>('phx-input input')?.value).toBe('alice');
    expect(element.querySelector<HTMLInputElement>('phx-password input')?.value).toBe('');
  });

  it('a lockout is shown from its key and returnTo outside the installation falls back to /', async () => {
    configure({
      'auth.login': [
        refused('auth.error.locked', 'forbidden'),
        ok({ state: 'authenticated', principal: PRINCIPAL }),
      ],
    });
    const harness = await RouterTestingHarness.create(
      `/login?returnTo=${encodeURIComponent('https://elsewhere.example/f/x')}`,
    );
    const router = TestBed.inject(Router);
    const element: HTMLElement = harness.fixture.nativeElement;
    type(element, 'phx-input input', 'alice');
    type(element, 'phx-password input', 'pa55');
    submit(element, 'password');
    await settle(harness.fixture);
    expect(banner(element).text).toBe(
      'Too many failed attempts. Try again later or ask an administrator to unlock the login.',
    );
    submit(element, 'password');
    await settle(harness.fixture);
    expect(router.url).toBe(SCREEN);
  });

  it('/login?key= posts auth.key.redeem on load and navigates to redirect', async () => {
    const client = configure({
      'auth.key.redeem': ok({ redirect: SCREEN, principal: PRINCIPAL, issuedBy: PRINCIPAL.id }),
    });
    const harness = await RouterTestingHarness.create('/login?key=kok_01J9');
    await settle(harness.fixture);
    expect(client.callsOf('auth.key.redeem').map((call) => call.params)).toEqual([
      { key: 'kok_01J9' },
    ]);
    expect(TestBed.inject(Router).url).toBe(SCREEN);
    expect(harness.fixture.nativeElement.querySelector('keel-test-tag-cloud')).not.toBeNull();
  });

  it('a refused key shows why, drops the key from the address and offers the password step', async () => {
    const client = configure(
      { 'auth.key.redeem': refused('auth.error.key') },
      { ...demoBoot(), principal: null },
    );
    const harness = await RouterTestingHarness.create('/login?key=kok_used&returnTo=%2Fx');
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(client.callsOf('auth.key.redeem')).toHaveLength(1);
    expect(TestBed.inject(Router).url).toBe('/login?returnTo=%2Fx');
    expect(element.querySelector('keel-login')?.getAttribute('data-step')).toBe('password');
    expect(banner(element)).toEqual({
      title: 'The login key was not accepted',
      text: 'The login key is not valid; it may have been used or expired',
    });
  });

  it('a key of another person is a question with both names, which keeps the key and takes the focus off the buttons', async () => {
    const client = configure({ 'auth.key.redeem': OTHER });
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(shownStep(element)).toBe('switch');
    expect(said(element)).toEqual([
      'Sign in as alice?',
      'You are signed in as owner. This session will end.',
    ]);
    expect(element.querySelector('form')).toBeNull();
    const question = element.querySelector('.asked');
    expect(document.activeElement).toBe(question);
    expect(question?.getAttribute('aria-describedby')).toBe(element.querySelector('.about')?.id);
    expect(client.callsOf('auth.key.redeem')).toHaveLength(1);
    expect(TestBed.inject(Router).url).toBe(KEY_PAGE);
  });

  it('the consent names the person whose session ends, and another person there by then is asked about again, which the second click of a double one does not answer', async () => {
    const client = configure({
      'auth.key.redeem': [
        OTHER,
        keyOther({ login: 'alice', current: 'bob', holder: 'p-bob' }),
        ok({ redirect: SCREEN, principal: PRINCIPAL, issuedBy: PRINCIPAL.id }),
      ],
    });
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    choice(element, 'switch').focus();
    expect(document.activeElement).toBe(choice(element, 'switch'));
    await choose(harness, 'switch');
    expect(shownStep(element)).toBe('switch');
    expect(said(element)[1]).toBe('You are signed in as bob. This session will end.');
    expect(document.activeElement).toBe(element.querySelector('.asked'));
    choice(element, 'switch').dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
    await settle(harness.fixture);
    expect(client.callsOf('auth.key.redeem')).toHaveLength(2);
    await choose(harness, 'switch');
    expect(client.callsOf('auth.key.redeem').map((call) => call.params)).toEqual([
      { key: 'kok_01J9' },
      { key: 'kok_01J9', replace: 'p-owner' },
      { key: 'kok_01J9', replace: 'p-bob' },
    ]);
    expect(TestBed.inject(Router).url).toBe(SCREEN);
  });

  it('staying opens / in place of the key and redeems nothing', async () => {
    const client = configure({ 'auth.key.redeem': OTHER });
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
    await choose(harness, 'stay');
    expect(navigate).toHaveBeenCalledWith('/', { replaceUrl: true });
    expect(TestBed.inject(Router).url).toBe(SCREEN);
    expect(client.callsOf('auth.key.redeem')).toHaveLength(1);
  });

  it.each([
    [
      'a dead key',
      refused('auth.error.key'),
      ['This link no longer works', 'You are signed in as owner.'],
    ],
    [
      'a question without the holder',
      keyOther({ login: 'alice', current: 'owner' }),
      ['The login key was not accepted', 'You are signed in as somebody else'],
    ],
  ])('%s is refused without the password form to who is signed in', async (_case, answer, text) => {
    const boot = demoBoot();
    if (!boot.principal) {
      throw new Error('the boot fixture is signed in');
    }
    const { id, login, level } = boot.principal;
    const actor: MetaActor = { id, login, level, via: 'su' };
    configure(
      { 'auth.key.redeem': answer },
      { ...boot, principal: { ...boot.principal, login: 'client', actor } },
    );
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(shownStep(element)).toBe('refused');
    expect(said(element)).toEqual(text);
    expect(document.activeElement).toBe(element.querySelector('.asked'));
    expect(element.querySelector('form')).toBeNull();
    expect(TestBed.inject(Router).url).toBe('/login');
    await choose(harness, 'go-on');
    expect(TestBed.inject(Router).url).toBe(SCREEN);
  });

  it('a consent without an answer leaves the question and the key, and nobody is named until the server says who it is', async () => {
    const client = configure({ 'auth.key.redeem': [OTHER, refused('auth.error.key')] });
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    const call = jest.spyOn(client, 'call');
    call.mockReturnValueOnce(offline());
    choice(element, 'switch').focus();
    await choose(harness, 'switch');
    expect(shownStep(element)).toBe('switch');
    expect(said(element)[0]).toBe('Sign in as alice?');
    expect(banner(element)).toEqual({ title: null, text: 'No connection to Keel' });
    expect(document.activeElement).toBe(element.querySelector('.asked'));
    expect([choice(element, 'switch').disabled, choice(element, 'stay').disabled]).toEqual([
      false,
      false,
    ]);
    expect(TestBed.inject(Router).url).toBe(KEY_PAGE);

    await choose(harness, 'switch');
    const consent = { key: 'kok_01J9', replace: 'p-owner' };
    expect(call.mock.calls.map(([, params]) => params)).toEqual([consent, consent]);
    expect(said(element)).toEqual([
      'This link no longer works',
      'The login key is not valid; it may have been used or expired',
    ]);
    const boots = jest.spyOn(client, 'boot');
    await choose(harness, 'go-on');
    expect(boots).toHaveBeenCalledTimes(1);
    expect(TestBed.inject(Router).url).toBe(SCREEN);
  });

  it('a key without an answer shows who is signed in the failure and keeps the key for a reload', async () => {
    const client = configure({});
    jest.spyOn(client, 'call').mockReturnValueOnce(offline());
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(shownStep(element)).toBe('refused');
    expect(said(element)).toEqual([
      'No connection to Keel',
      'The installation did not answer; reload the page',
    ]);
    expect(element.querySelector('form')).toBeNull();
    expect(TestBed.inject(Router).url).toBe(KEY_PAGE);
  });

  it('a session that ended under the question is worth one more try and then the password step', async () => {
    const client = configure({
      'auth.key.redeem': [OTHER, refused('keel.error.unauthenticated')],
    });
    const harness = await RouterTestingHarness.create(KEY_PAGE);
    await settle(harness.fixture);
    await choose(harness, 'switch');
    const consent = { key: 'kok_01J9', replace: 'p-owner' };
    expect(client.callsOf('auth.key.redeem').map((call) => call.params)).toEqual([
      { key: 'kok_01J9' },
      consent,
      consent,
    ]);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(shownStep(element)).toBe('password');
    expect(banner(element)).toEqual({
      title: 'The login key was not accepted',
      text: 'Sign in to continue',
    });
    expect(TestBed.inject(Router).url).toBe('/login');
  });

  it('a 401 from any call lands on /login with returnTo set to the screen it came from, except on the login page itself', async () => {
    const client = configure({});
    const fixture = TestBed.createComponent(KeelShellComponent);
    const router = TestBed.inject(Router);
    const boot = TestBed.inject(KeelBoot);
    fixture.detectChanges();
    expect(fixture.nativeElement.getAttribute('data-startup')).toBe('loading');
    await router.navigateByUrl(`${SCREEN}?tab=all`);
    await settle(fixture);
    expect(fixture.nativeElement.getAttribute('data-startup')).toBe('ready');
    expect(fixture.nativeElement.querySelector('keel-test-tag-cloud')).not.toBeNull();
    const loads = jest.spyOn(client, 'boot');
    const stream = QuietEventSource.last();
    expect(stream?.url).toBe('/api/v1/events');
    expect(stream?.readyState).toBe(0);

    client.expire();
    await settle(fixture);
    expect(router.url).toBe(`/login?returnTo=${encodeURIComponent(`${SCREEN}?tab=all`)}`);
    expect(fixture.nativeElement.querySelector('keel-login')).not.toBeNull();
    expect(fixture.nativeElement.querySelector('keel-layout')).toBeNull();
    expect(stream?.readyState).toBe(2);
    expect(loads).toHaveBeenCalledTimes(1);
    expect(boot.loaded()).toBe(true);

    client.expire();
    await settle(fixture);
    expect(router.url).toBe(`/login?returnTo=${encodeURIComponent(`${SCREEN}?tab=all`)}`);
    expect(loads).toHaveBeenCalledTimes(1);
  });

  it('a 401 that arrives while the logout is already on its way leaves the plain /login in place', async () => {
    const client = configure({ [AUTH_LOGOUT]: ok({}) });
    const fixture = TestBed.createComponent(KeelShellComponent);
    const router = TestBed.inject(Router);
    fixture.detectChanges();
    await router.navigateByUrl(SCREEN);
    await settle(fixture);
    expect(fixture.nativeElement.querySelector('keel-test-tag-cloud')).not.toBeNull();

    const leaving = router.navigateByUrl('/logout');
    client.expire();
    await expect(leaving).resolves.toBe(true);
    await settle(fixture);
    expect(client.callsOf(AUTH_LOGOUT)).toHaveLength(1);
    expect(router.url).toBe('/login');
    expect(fixture.nativeElement.querySelector('keel-login')).not.toBeNull();
  });
});

const PANEL: PageAddress = {
  origin: 'https://panel.example.com:8443',
  hostname: 'panel.example.com',
};
const SERVICE_URL = 'https://accounts.example.com/authorize?state=st_1';
const GOOGLE: SignInMethod = { id: 'm-google', kind: 'google', name: 'Google' };
const EVERY_KIND: SignInMethod[] = [
  { id: 'm-github', kind: 'github', name: 'GitHub' },
  { id: 'm-sso', kind: 'oidc', name: 'Example SSO' },
  { id: 'm-microsoft', kind: 'microsoft', name: 'Microsoft' },
  { id: 'm-staff', kind: 'oidc', name: 'Staff <b>' },
  GOOGLE,
];

function offered(methods: SignInMethod[], address = PANEL.origin, passkey = false): Envelope {
  return ok({ address, methods, passkey });
}

function keeping(methods: SignInMethod[], passkey = false, rememberDays = 30): Envelope {
  return ok({ address: PANEL.origin, methods, passkey, rememberDays });
}

function started(url = SERVICE_URL): Envelope {
  const expiresAt = new Date(Date.now() + 600_000).toISOString();
  return ok({ url, state: 'st_1', binder: 'bi_1', expiresAt });
}

function bytes(...values: number[]): ArrayBuffer {
  return Uint8Array.from(values).buffer;
}

describe('the ways to sign in', () => {
  const leave = jest.fn();
  const ask = jest.fn();

  function open(
    answers: Record<string, Envelope | Envelope[]>,
    page: PageAddress = PANEL,
    url = `/login?returnTo=${ENCODED_SCREEN}`,
  ): Promise<RouterTestingHarness> {
    configure(answers);
    TestBed.overrideProvider(KEEL_OPEN_EXTERNAL, { useValue: leave });
    TestBed.overrideProvider(KEEL_PAGE_ADDRESS, { useValue: page });
    return RouterTestingHarness.create(url);
  }

  async function press(harness: RouterTestingHarness, way: string): Promise<void> {
    const element: HTMLElement = harness.fixture.nativeElement;
    element.querySelector<HTMLButtonElement>(`button[data-way="${way}"]`)?.click();
    await settle(harness.fixture);
  }

  function client(): KeelMockClient {
    return TestBed.inject(KeelClient) as KeelMockClient;
  }

  function wayOf(harness: RouterTestingHarness, way: string): HTMLButtonElement | null {
    const element: HTMLElement = harness.fixture.nativeElement;
    return element.querySelector<HTMLButtonElement>(`button[data-way="${way}"]`);
  }

  function idle(harness: RouterTestingHarness): boolean[] {
    const element: HTMLElement = harness.fixture.nativeElement;
    return [
      ...element.querySelectorAll<HTMLButtonElement>('button[data-way], button[type="submit"]'),
    ].map((button) => !button.disabled);
  }

  function box(harness: RouterTestingHarness): HTMLInputElement | null {
    const element: HTMLElement = harness.fixture.nativeElement;
    return element.querySelector<HTMLInputElement>('phx-checkbox input');
  }

  async function tick(harness: RouterTestingHarness): Promise<void> {
    box(harness)?.click();
    await settle(harness.fixture);
  }

  async function signIn(harness: RouterTestingHarness): Promise<void> {
    const element: HTMLElement = harness.fixture.nativeElement;
    type(element, 'phx-input input', 'alice');
    type(element, 'phx-password input', 'pa55');
    submit(element, 'password');
    await settle(harness.fixture);
  }

  beforeEach(() => {
    localStorage.clear();
    leave.mockReset();
    ask.mockReset();
    Object.defineProperty(window, 'PublicKeyCredential', { configurable: true, value: jest.fn() });
    Object.defineProperty(navigator, 'credentials', { configurable: true, value: { get: ask } });
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
    TestBed.resetTestingModule();
    Reflect.deleteProperty(window, 'PublicKeyCredential');
    Reflect.deleteProperty(navigator, 'credentials');
  });

  it('own services come first, then one wide well-known service, a row of the others and the passkey, with one submit button on the page', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered(EVERY_KIND, PANEL.origin, true),
    });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    const ways = [...element.querySelectorAll<HTMLButtonElement>('button[data-way]')];
    expect(
      ways.map((way) => [
        way.dataset['way'],
        way.querySelector('.label')?.textContent ?? null,
        way.getAttribute('aria-label'),
        way.type,
      ]),
    ).toEqual([
      ['oidc', 'Continue with Example SSO', null, 'button'],
      ['oidc', 'Continue with Staff <b>', null, 'button'],
      ['google', 'Continue with Google', null, 'button'],
      ['microsoft', null, 'Continue with Microsoft', 'button'],
      ['github', null, 'Continue with GitHub', 'button'],
      ['passkey', 'Use a passkey', null, 'button'],
    ]);
    expect(element.querySelectorAll('button[type="submit"]')).toHaveLength(1);
    expect(element.querySelectorAll('form button[data-way]')).toHaveLength(0);
    const forgot = element.querySelectorAll('.forgot');
    expect(forgot).toHaveLength(1);
    const line = element.querySelector('.or');
    expect(
      line && forgot[0].compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it('two services are both wide buttons with their names and no row of icons is left', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([{ id: 'm-github', kind: 'github', name: 'GitHub' }, GOOGLE]),
    });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    const ways = [...element.querySelectorAll<HTMLButtonElement>('button[data-way]')];
    expect(ways.map((way) => way.querySelector('.label')?.textContent)).toEqual([
      'Continue with Google',
      'Continue with GitHub',
    ]);
    expect(element.querySelector('.squares')).toBeNull();
  });

  it.each([
    ['a refusal', refused('keel.error.not_found', 'not_found')],
    ['no methods', offered([])],
    ['a script address', offered([GOOGLE], 'javascript:alert(1)')],
    ['a plain http address', offered([GOOGLE], 'http://panel.example.com')],
    ['an address with a name', offered([GOOGLE], 'https://panel@evil.example')],
  ])('%s leaves the password form alone', async (_case, answer) => {
    const harness = await open({ [AUTH_METHOD_OFFERED]: answer });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('form[data-step="password"]')).not.toBeNull();
    expect(element.querySelector('[data-way]')).toBeNull();
    expect(element.querySelector('.or')).toBeNull();
    expect(element.querySelectorAll('.forgot')).toHaveLength(1);
    expect(element.querySelector('phx-banner')).toBeNull();
  });

  it('a page opened under another address links to the one where the sign-in works', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE], 'https://keel.example.com'),
    });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('button[data-way]')).toBeNull();
    expect(element.querySelector('a[data-way="google"]')?.getAttribute('href')).toBe(
      `https://keel.example.com/login?returnTo=${ENCODED_SCREEN}`,
    );
  });

  it('a pressed service is remembered with its binder before the page leaves', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE]),
      [AUTH_PROVIDER_START]: started(),
    });
    await settle(harness.fixture);
    let kept: string | null = null;
    leave.mockImplementation(() => (kept = localStorage.getItem(`${ATTEMPT_PREFIX}st_1`)));
    await press(harness, 'google');
    expect(client().callsOf(AUTH_PROVIDER_START)[0].params).toEqual({ method: 'm-google' });
    expect(leave).toHaveBeenCalledWith(SERVICE_URL);
    expect(JSON.parse(kept ?? '') as SignInAttempt).toEqual({
      binder: 'bi_1',
      purpose: 'sign-in',
      method: 'm-google',
      returnTo: SCREEN,
      until: expect.any(Number),
    });
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('[data-way="google"]')?.getAttribute('aria-busy')).toBe('true');
    expect(element.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
  });

  it.each([
    ['a script url', 'javascript:alert(1)'],
    ['a plain http url', 'http://accounts.example.com/authorize'],
    ['a url with a name', 'https://accounts.example.com@evil.example/authorize'],
    ['a url with a password', 'https://:pw@evil.example/authorize'],
  ])('%s from the start of a sign-in is not followed', async (_case, url) => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE]),
      [AUTH_PROVIDER_START]: started(url),
    });
    await settle(harness.fixture);
    await press(harness, 'google');
    expect(leave).not.toHaveBeenCalled();
    expect(localStorage).toHaveLength(0);
    expect(banner(harness.fixture.nativeElement).text).toBe('Sign-in failed');
  });

  it('plain http is followed when the page itself is open on this machine', async () => {
    const local: PageAddress = { origin: 'http://127.0.0.1:8080', hostname: '127.0.0.1' };
    const harness = await open(
      {
        [AUTH_METHOD_OFFERED]: offered([GOOGLE], local.origin),
        [AUTH_PROVIDER_START]: started('http://127.0.0.1:9090/authorize'),
      },
      local,
    );
    await settle(harness.fixture);
    await press(harness, 'google');
    expect(leave).toHaveBeenCalledWith('http://127.0.0.1:9090/authorize');
  });

  it('a sign-in finishes in a browser whose clock is an hour ahead of the server', async () => {
    const start = started();
    const now = Date.now.bind(Date);
    jest.spyOn(Date, 'now').mockImplementation(() => now() + 3_600_000);
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE]),
      [AUTH_PROVIDER_START]: start,
      [AUTH_PROVIDER_FINISH]: ok({ state: 'authenticated', principal: PRINCIPAL }),
    });
    await settle(harness.fixture);
    await press(harness, 'google');
    await harness.navigateByUrl('/auth/callback/m-google?code=co_1&state=st_1');
    await settle(harness.fixture);
    expect(client().callsOf(AUTH_PROVIDER_FINISH)).toHaveLength(1);
    expect(TestBed.inject(Router).url).toBe(SCREEN);
  });

  it('a page brought back from the cache of the browser offers its buttons again', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE], PANEL.origin, true),
      [AUTH_PROVIDER_START]: started(),
    });
    await settle(harness.fixture);
    await press(harness, 'google');
    expect(idle(harness)).toEqual([false, false, false]);
    window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
    await settle(harness.fixture);
    expect(idle(harness)).toEqual([true, true, true]);
  });

  it('a departure that did not happen frees the buttons after ten seconds', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE], PANEL.origin, true),
      [AUTH_PROVIDER_START]: started(),
    });
    await settle(harness.fixture);
    jest.useFakeTimers();
    wayOf(harness, 'google')?.click();
    await jest.advanceTimersByTimeAsync(LEAVE_PATIENCE_MS - 1);
    harness.detectChanges();
    expect(idle(harness)).toEqual([false, false, false]);
    await jest.advanceTimersByTimeAsync(1);
    harness.detectChanges();
    expect(idle(harness)).toEqual([true, true, true]);
  });

  it('a method switched off while the page was open tells why and gets the focus back', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE]),
      [AUTH_PROVIDER_START]: {
        ok: false,
        error: {
          code: 'validation',
          key: 'keel.error.validation',
          requestId: 'req-refused',
          fields: [
            { path: 'method', key: 'auth.error.method_unknown', params: { method: 'm-google' } },
          ],
        },
      },
    });
    document.body.append(harness.fixture.nativeElement);
    await settle(harness.fixture);
    await press(harness, 'google');
    expect(banner(harness.fixture.nativeElement).text).toBe('The method m-google is not offered');
    expect(document.activeElement).toBe(wayOf(harness, 'google'));
  });

  it('a browser that keeps nothing does not start a sign-in', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([GOOGLE]),
      [AUTH_PROVIDER_START]: started(),
    });
    await settle(harness.fixture);
    const full = jest.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('full', 'QuotaExceededError');
    });
    await press(harness, 'google');
    full.mockRestore();
    expect(leave).not.toHaveBeenCalled();
    expect(banner(harness.fixture.nativeElement).text).toBe('Sign-in failed');
  });

  it('opening the login page removes expired attempts and keeps the live ones', async () => {
    const attempt: SignInAttempt = {
      binder: 'bi',
      purpose: 'sign-in',
      method: 'm-google',
      returnTo: '/',
      until: Date.now() + 60_000,
    };
    localStorage.setItem(`${ATTEMPT_PREFIX}live`, JSON.stringify(attempt));
    localStorage.setItem(`${ATTEMPT_PREFIX}old`, JSON.stringify({ ...attempt, until: 1 }));
    localStorage.setItem('keel.workspace.x', 'kept');
    await open({ [AUTH_METHOD_OFFERED]: offered([]) });
    expect(Object.keys(localStorage).sort()).toEqual([`${ATTEMPT_PREFIX}live`, 'keel.workspace.x']);
  });

  it('a passkey answer is sent as base64url and opens returnTo', async () => {
    ask.mockResolvedValue({
      rawId: bytes(251, 255),
      response: {
        clientDataJSON: bytes(123, 125),
        authenticatorData: bytes(255, 254, 253),
        signature: bytes(1),
        userHandle: bytes(48, 49),
      },
    });
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([], PANEL.origin, true),
      'auth.passkey.challenge': ok({
        challenge: '-_8',
        rpId: PANEL.hostname,
        timeout: 300_000,
      }),
      [AUTH_PASSKEY_VERIFY]: ok({ state: 'authenticated', principal: PRINCIPAL }),
    });
    await settle(harness.fixture);
    await press(harness, 'passkey');
    await settle(harness.fixture);
    expect(ask).toHaveBeenCalledWith({
      signal: expect.any(AbortSignal),
      publicKey: {
        challenge: Uint8Array.of(251, 255),
        rpId: PANEL.hostname,
        timeout: 300_000,
        allowCredentials: [],
        userVerification: 'required',
      },
    });
    expect(client().callsOf(AUTH_PASSKEY_VERIFY)[0].params).toEqual({
      id: '-_8',
      clientData: 'e30',
      authenticatorData: '__79',
      signature: 'AQ',
      userHandle: 'MDE',
    });
    expect(TestBed.inject(Router).url).toBe(SCREEN);
  });

  it.each([
    ['closing the passkey window says nothing', 'NotAllowedError', null],
    ['an interrupted passkey says nothing', 'AbortError', null],
    ['any other passkey failure is shown', 'SecurityError', 'Sign-in failed'],
  ])('%s', async (_case, name, text) => {
    ask.mockRejectedValue(new DOMException('refused', name));
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([], PANEL.origin, true),
      'auth.passkey.challenge': ok({ challenge: 'AQ', rpId: PANEL.hostname, timeout: 1000 }),
    });
    await settle(harness.fixture);
    await press(harness, 'passkey');
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(ask).toHaveBeenCalledTimes(1);
    expect(banner(element).text).toBe(text);
    expect(client().callsOf(AUTH_PASSKEY_VERIFY)).toHaveLength(0);
    expect(wayOf(harness, 'passkey')?.disabled).toBe(false);
    expect(document.activeElement).toBe(wayOf(harness, 'passkey'));
  });

  it('leaving the login page interrupts the passkey', async () => {
    ask.mockReturnValue(new Promise(() => undefined));
    const harness = await open({
      [AUTH_METHOD_OFFERED]: offered([], PANEL.origin, true),
      'auth.passkey.challenge': ok({ challenge: 'AQ', rpId: PANEL.hostname, timeout: 1000 }),
    });
    await settle(harness.fixture);
    await press(harness, 'passkey');
    const { signal } = ask.mock.calls[0][0] as CredentialRequestOptions;
    expect(signal?.aborted).toBe(false);
    await harness.navigateByUrl('/reset');
    expect(signal?.aborted).toBe(true);
  });

  it.each([
    ['zero days', keeping([GOOGLE], false, 0)],
    ['an answer without the days', offered([GOOGLE])],
    ['a failed list', refused('keel.error.not_found', 'not_found')],
  ])('%s offers no box to stay signed in', async (_case, answer) => {
    const harness = await open({ [AUTH_METHOD_OFFERED]: answer });
    await settle(harness.fixture);
    expect(box(harness)).toBeNull();
  });

  it('a ticked box goes into auth.login and an unticked one sends nothing', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: keeping([]),
      'auth.login': refused('auth.error.credentials'),
    });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('phx-checkbox')?.textContent).toContain(
      'For 30 days after the last visit',
    );
    expect(box(harness)?.checked).toBe(false);
    await signIn(harness);
    await tick(harness);
    await signIn(harness);
    await tick(harness);
    await signIn(harness);
    expect(
      client()
        .callsOf('auth.login')
        .map((call) => call.params),
    ).toStrictEqual([
      { login: 'alice', password: 'pa55' },
      { login: 'alice', password: 'pa55', remember: true },
      { login: 'alice', password: 'pa55' },
    ]);
  });

  it('a ticked box goes into the start of a service and of a passkey', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: keeping([GOOGLE], true),
      [AUTH_PROVIDER_START]: refused('auth.error.locked', 'forbidden'),
      'auth.passkey.challenge': refused('auth.error.locked', 'forbidden'),
    });
    await settle(harness.fixture);
    await tick(harness);
    await press(harness, 'google');
    await press(harness, 'passkey');
    expect(client().callsOf(AUTH_PROVIDER_START)[0].params).toStrictEqual({
      method: 'm-google',
      remember: true,
    });
    expect(client().callsOf('auth.passkey.challenge')[0].params).toStrictEqual({ remember: true });
  });

  it('the tick survives the way back from the code step, which is sent nothing about it', async () => {
    const harness = await open({
      [AUTH_METHOD_OFFERED]: keeping([]),
      'auth.login': ok({ state: 'totp', challenge: 'ch_01J9' }),
      'auth.totp.verify': refused('auth.error.code'),
    });
    await settle(harness.fixture);
    const element: HTMLElement = harness.fixture.nativeElement;
    await tick(harness);
    await signIn(harness);
    type(element, 'form[data-step="code"] phx-input input', '000000');
    submit(element, 'code');
    await settle(harness.fixture);
    expect(client().callsOf('auth.totp.verify')[0].params).toStrictEqual({
      challenge: 'ch_01J9',
      code: '000000',
    });
    element.querySelector<HTMLButtonElement>('.back')?.click();
    await settle(harness.fixture);
    expect(box(harness)?.checked).toBe(true);
    await signIn(harness);
    expect(client().callsOf('auth.login')[1].params).toStrictEqual({
      login: 'alice',
      password: 'pa55',
      remember: true,
    });
  });
});
