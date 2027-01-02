import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Envelope, Messages } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelScreenComponent,
  type KeelWorkspaceHost,
} from '@globalart/keel/renderer';
import {
  METHOD_CHECK,
  METHOD_CREATE,
  METHOD_GET,
  METHOD_NEW,
  METHOD_UPDATE,
  provideKeelShellViews,
} from '@globalart/keel/shell';
import { KeelMockClient, mergeMessages, type CannedAnswer } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { METHOD_SAMPLE_MESSAGES, methodSample } from './method/method.sample';

const ROOT = resolve(__dirname, '../../../../..');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(ROOT, name), 'utf8')) as T;
}

const BOOT = load<Boot>('contracts/fixtures/boot-none.json');
const MESSAGES = mergeMessages(load<Messages>('crates/kernel/i18n/en.json'), {
  ...METHOD_SAMPLE_MESSAGES,
});
const WORDS = mergeMessages(MESSAGES, {
  auth: {
    'method.kind.google': 'Google',
    'method.kind.microsoft': 'Microsoft',
    'method.kind.apple': 'Apple',
    'method.kind.facebook': 'Facebook',
    'method.kind.github': 'GitHub',
    'method.kind.gitlab': 'GitLab',
    'method.kind.oidc': 'OpenID Connect',
    'error.shell_url_https': 'Set the https address first',
    'error.method_exists': '{kind} is already added',
    'error.issuer': 'The issuer address does not fit ({reason})',
  },
});

const KEY = '-----BEGIN PRIVATE KEY-----\nMIGTAgEAMBMGByqGSM49\n-----END PRIVATE KEY-----';
const FIRST = '01j8a0000000000000000000a1';
const SECOND = '01j8a0000000000000000000a2';
const STORED = {
  id: FIRST,
  kind: 'oidc',
  name: 'Staff SSO',
  enabled: true,
  state: 'on',
  issuer: 'https://sso.example.com',
  tenant: null,
  clientId: 'panel',
  audience: 'linked',
  createLogin: false,
  factor: 'ask',
  redirect: `https://panel.example.com/auth/callback/${FIRST}`,
  hasSecret: true,
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

function refused(key: string, path?: string, params?: Record<string, unknown>): Envelope {
  return {
    ok: false,
    error: {
      code: 'validation',
      key,
      params,
      fields: path === undefined ? undefined : [{ path, key, params }],
    },
  };
}

function fresh(id: string): Envelope {
  return ok({ id, redirect: `https://panel.example.com/auth/callback/${id}` });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 2; round += 1) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
    TestBed.inject(ApplicationRef).tick();
  }
}

async function render(
  func: string,
  answers: Record<string, CannedAnswer>,
  params: Record<string, unknown> = {},
) {
  const client = new KeelMockClient({
    boot: BOOT,
    descriptors: [methodSample(METHOD_CREATE), methodSample(METHOD_UPDATE)],
    catalogue: { lang: 'en', messages: WORDS },
    answers: { 'keel.account.options': ok({ data: [], more: false }), ...answers },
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
  const leave = jest.spyOn(TestBed.inject(KeelNavigation), 'leave').mockImplementation(() => {});
  const success = jest.spyOn(TestBed.inject(PhxToastService), 'success');
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', func);
  fixture.componentRef.setInput('params', params);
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
    leave,
    success,
    find,
    unsaved: () => fixture.componentInstance.unsaved(),
    async quit(): Promise<void> {
      fixture.destroy();
      await new Promise((done) => setTimeout(done, 0));
    },
    shown: () =>
      [...element.querySelectorAll('keel-field')].map((field) => field.getAttribute('data-field')),
    input: (name: string) =>
      find<HTMLInputElement>(`keel-field[data-field="${name}"] :is(input, textarea)`),
    async type(name: string, value: string): Promise<void> {
      const input = this.input(name);
      input.value = value;
      input.dispatchEvent(new Event('input'));
      await settle(fixture);
    },
    async click(selector: string): Promise<void> {
      find(selector).click();
      await settle(fixture);
    },
    async press(selector: string, key: string): Promise<void> {
      find(selector).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
      await settle(fixture);
    },
    checked: () =>
      find('keel-method-cards [role="radio"][aria-checked="true"]').getAttribute('data-kind'),
    address: () => find<HTMLInputElement>('[data-redirect] input').value,
  };
}

function card(kind: string): string {
  return `[role="radio"][data-kind="${kind}"]`;
}

describe('the sign-in method form of the shell', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('typed input counts as unsaved until the method is saved', async () => {
    const page = await render(
      METHOD_UPDATE,
      { [METHOD_GET]: ok(STORED), [METHOD_UPDATE]: ok(STORED) },
      { id: FIRST },
    );
    expect(page.unsaved()).toBe(false);
    await page.type('name', 'Staff');
    expect(page.unsaved()).toBe(true);
    await page.click('button.save');
    expect(page.leave).toHaveBeenCalled();
    expect(page.unsaved()).toBe(false);
  });

  it('X and Cancel ask before typed input is dropped', async () => {
    const confirmDiscard = jest.fn().mockResolvedValue(false);
    const host: Partial<KeelWorkspaceHost> = {
      activeId: () => null,
      canLeave: () => true,
      retitle: () => undefined,
      confirmDiscard,
    };
    TestBed.configureTestingModule({ providers: [{ provide: KEEL_WORKSPACE, useValue: host }] });
    const page = await render(METHOD_UPDATE, { [METHOD_GET]: ok(STORED) }, { id: FIRST });

    await page.click('button.cancel');
    expect(confirmDiscard).not.toHaveBeenCalled();
    expect(page.leave).toHaveBeenCalledTimes(1);

    await page.type('name', 'Staff');
    await page.click('button.cancel');
    await page.click('phx-form-sheet .header__close');
    expect(confirmDiscard).toHaveBeenCalledTimes(2);
    expect(page.leave).toHaveBeenCalledTimes(1);

    confirmDiscard.mockResolvedValue(true);
    await page.click('button.cancel');
    expect(page.leave).toHaveBeenCalledTimes(2);
  });

  it('a refusal that arrives after the form was left is told in a toast', async () => {
    const page = await render(
      METHOD_UPDATE,
      {
        [METHOD_GET]: ok(STORED),
        [METHOD_UPDATE]: refused('auth.error.issuer', 'issuer', { reason: 'mismatch' }),
      },
      { id: FIRST },
    );
    const danger = jest.spyOn(TestBed.inject(PhxToastService), 'danger');
    page.find('button.save').click();
    await page.quit();
    expect(danger).toHaveBeenCalledWith('The issuer address does not fit (mismatch)', {
      title: expect.any(String),
    });
  });

  it('the cards are a radiogroup the arrows walk and the fields follow the chosen kind', async () => {
    const page = await render(METHOD_CREATE, { [METHOD_NEW]: fresh(FIRST) });
    expect(
      page.element.querySelectorAll('keel-method-cards [role="radiogroup"] [role="radio"]'),
    ).toHaveLength(7);
    expect(page.checked()).toBe('oidc');
    expect(page.shown()).toEqual(['name', 'issuer', 'clientId', 'secret', 'audience', 'factor']);

    await page.press(card('oidc'), 'ArrowRight');
    expect(page.checked()).toBe('google');
    await page.press(card('google'), 'ArrowLeft');
    expect(page.checked()).toBe('oidc');

    await page.click(card('github'));
    expect(page.shown()).toEqual(['clientId', 'secret', 'factor']);
    await page.click(card('apple'));
    expect(page.shown()).toEqual(['clientId', 'teamId', 'keyId', 'privateKey', 'factor']);
    await page.click(card('microsoft'));
    expect(page.shown()).toEqual(['tenant', 'clientId', 'secret', 'factor']);
  });

  it('another card empties the secrets typed for the one before', async () => {
    const page = await render(METHOD_CREATE, {
      [METHOD_NEW]: [fresh(FIRST), fresh('github'), fresh('apple'), fresh('google')],
      [METHOD_CHECK]: ok({ client: 'accepted', groups: 'undeclared' }),
    });
    await page.type('secret', 'hush-hush');
    await page.click(card('github'));
    expect(page.input('secret').value).toBe('');

    await page.click(card('apple'));
    expect(page.input('privateKey').tagName).toBe('TEXTAREA');
    await page.type('privateKey', KEY);
    await page.click(card('google'));
    await page.type('clientId', 'panel');
    await page.type('secret', 'fresh-one');
    await page.click('button.check');
    const [sent] = page.client.callsOf(METHOD_CHECK);
    expect(sent?.params).toMatchObject({ secret: 'fresh-one' });
    expect(sent?.params).not.toHaveProperty('privateKey');
  });

  it('a private key keeps its lines and an edit neither shows nor resends it', async () => {
    const stored = { ...STORED, id: 'apple', kind: 'apple', issuer: null, privateKey: 'leaked' };
    const page = await render(
      METHOD_UPDATE,
      { [METHOD_GET]: ok(stored), [METHOD_UPDATE]: ok(stored) },
      { id: 'apple' },
    );
    await page.type('teamId', 'ABCDE12345');
    await page.type('keyId', 'ABCDE12345');
    expect(page.input('privateKey').value).toBe('');
    await page.click('button.save');
    expect(page.client.callsOf(METHOD_UPDATE)[0]?.params).not.toHaveProperty('privateKey');

    await page.type('privateKey', KEY);
    await page.click('button.save');
    expect(page.client.callsOf(METHOD_UPDATE)[1]?.params).toMatchObject({ privateKey: KEY });
  });

  it('create goes with the id auth.method.new gave for the last chosen card and empties the secret', async () => {
    const page = await render(METHOD_CREATE, {
      [METHOD_NEW]: [fresh(FIRST), fresh('github'), fresh(SECOND)],
      [METHOD_CREATE]: ok({ id: SECOND }),
    });
    expect(page.address()).toBe(`https://panel.example.com/auth/callback/${FIRST}`);
    await page.click(card('github'));
    expect(page.address()).toBe('https://panel.example.com/auth/callback/github');
    await page.click(card('oidc'));
    expect(page.client.callsOf(METHOD_NEW).map((call) => call.params)).toEqual([
      { kind: 'oidc' },
      { kind: 'github' },
      { kind: 'oidc' },
    ]);

    await page.type('name', 'Staff SSO');
    await page.type('issuer', 'https://sso.example.com');
    await page.type('clientId', 'panel');
    await page.type('secret', 'hush-hush');
    await page.click('button.save');
    expect(page.client.callsOf(METHOD_CREATE).map((call) => call.params)).toEqual([
      expect.objectContaining({ id: SECOND, kind: 'oidc', clientId: 'panel', secret: 'hush-hush' }),
    ]);
    expect(page.client.callsOf(METHOD_CREATE)[0]?.params).not.toHaveProperty('privateKey');
    expect(page.input('secret').value).toBe('');
    expect(page.success).toHaveBeenCalledWith('Add a method completed');
    expect(page.leave).toHaveBeenCalled();
  });

  it('without an https shell address the reason stands above the form and Add is closed', async () => {
    const page = await render(METHOD_CREATE, {
      [METHOD_NEW]: refused('auth.error.shell_url_https'),
    });
    expect(page.find('keel-findings').textContent).toContain('Set the https address first');
    expect(page.find<HTMLButtonElement>('button.save').disabled).toBe(true);
    expect(page.find<HTMLButtonElement>('button.check').disabled).toBe(true);
    expect(page.element.querySelector('[data-redirect]')).toBeNull();
  });

  it('an error of the kind field the create form hides stands in the banner', async () => {
    const page = await render(METHOD_CREATE, {
      [METHOD_NEW]: [fresh(FIRST), fresh('github')],
      [METHOD_CREATE]: refused('auth.error.method_exists', 'kind', { kind: 'GitHub' }),
    });
    await page.click(card('github'));
    await page.type('clientId', 'panel');
    await page.type('secret', 'hush-hush');
    await page.click('button.save');
    expect(page.find('keel-findings').textContent).toContain('GitHub is already added');
    expect(page.leave).not.toHaveBeenCalled();
  });

  it('an edit leaves an untyped secret out and offers links only for a changed client ID', async () => {
    const page = await render(
      METHOD_UPDATE,
      { [METHOD_GET]: ok(STORED), [METHOD_UPDATE]: ok(STORED) },
      { id: FIRST },
    );
    expect(page.element.querySelector('keel-method-cards')).toBeNull();
    expect(page.client.callsOf(METHOD_GET).map((call) => call.params)).toEqual([{ id: FIRST }]);
    expect(page.client.callsOf(METHOD_NEW)).toEqual([]);
    expect(page.address()).toBe(STORED.redirect);
    expect(page.input('issuer').disabled).toBe(true);
    expect(page.input('secret').value).toBe('');
    expect(page.shown()).not.toContain('links');

    await page.click('button.save');
    const [untouched] = page.client.callsOf(METHOD_UPDATE);
    expect(untouched?.params).toMatchObject({ id: FIRST, clientId: 'panel' });
    expect(untouched?.params).not.toHaveProperty('secret');
    expect(untouched?.params).not.toHaveProperty('links');

    await page.type('clientId', 'another');
    expect(page.shown()).toContain('links');
    await page.click('button.save');
    expect(page.client.callsOf(METHOD_UPDATE)[1]?.params).toMatchObject({
      clientId: 'another',
      links: 'drop',
    });
  });

  it('an edit sends audience and factor even where the kind hides them', async () => {
    const stored = { ...STORED, id: 'github', kind: 'github', issuer: null, factor: 'trust' };
    const page = await render(
      METHOD_UPDATE,
      { [METHOD_GET]: ok(stored), [METHOD_UPDATE]: ok(stored) },
      { id: 'github' },
    );
    expect(page.shown()).not.toContain('audience');
    await page.click('button.save');
    expect(page.client.callsOf(METHOD_UPDATE)[0]?.params).toMatchObject({
      audience: 'linked',
      factor: 'trust',
    });
  });

  it('a check of a new method goes with the id auth.method.new gave', async () => {
    const page = await render(METHOD_CREATE, {
      [METHOD_NEW]: [fresh(FIRST), fresh('github')],
      [METHOD_CHECK]: ok({ client: 'refused', groups: 'undeclared' }),
    });
    await page.click(card('github'));
    await page.type('clientId', 'panel');
    await page.type('secret', 'hush-hush');
    await page.click('button.check');
    expect(page.client.callsOf(METHOD_CHECK)[0]?.params).toMatchObject({ id: 'github' });
    expect(page.find('phx-banner.verdict').getAttribute('data-client')).toBe('refused');
    expect(page.element.querySelector('[data-groups]')).toBeNull();
  });

  it('an unknown verdict without an answer of the provider says so', async () => {
    const page = await render(
      METHOD_UPDATE,
      { [METHOD_GET]: ok(STORED), [METHOD_CHECK]: ok({ client: 'unknown', groups: 'declared' }) },
      { id: FIRST },
    );
    await page.click('button.check');
    expect(page.find('phx-banner.verdict').textContent?.trim()).toBe(
      'The provider did not say whether it accepts the client',
    );
  });

  it('a check saves nothing and shows the answer of the provider as text', async () => {
    const page = await render(
      METHOD_UPDATE,
      {
        [METHOD_GET]: ok({ ...STORED, audience: 'group', group: 'staff' }),
        [METHOD_CHECK]: [
          ok({ client: 'unknown', answer: '<b>nope</b>', groups: 'undeclared' }),
          ok({ client: 'accepted', groups: 'declared' }),
          refused('auth.error.issuer', 'issuer', { reason: 'mismatch' }),
        ],
      },
      { id: FIRST },
    );
    await page.click('button.check');
    const verdict = () => page.find('phx-banner.verdict');
    expect(verdict().textContent).toContain('The provider answered: <b>nope</b>');
    expect(verdict().querySelector('b')).toBeNull();
    expect(verdict().querySelector('[data-groups]')?.textContent).toBe(
      'The provider does not say that it names the groups',
    );
    expect(page.client.callsOf(METHOD_CHECK)[0]?.params).toMatchObject({ id: FIRST });

    await page.click('button.check');
    expect(verdict().getAttribute('data-client')).toBe('accepted');
    expect(verdict().textContent).toContain('The provider accepts the client and its secret');

    await page.click('button.check');
    expect(page.element.querySelector('phx-banner.verdict')).toBeNull();
    expect(page.find('keel-field[data-field="issuer"]').textContent).toContain(
      'The issuer address does not fit (mismatch)',
    );
    expect(page.client.callsOf(METHOD_UPDATE)).toEqual([]);
    expect(page.leave).not.toHaveBeenCalled();
  });
});
