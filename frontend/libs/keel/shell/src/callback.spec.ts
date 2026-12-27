import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { Location } from '@angular/common';
import { TestBed } from '@angular/core/testing';
import { Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import {
  AUTH_IDENTITY_CONFIRM,
  AUTH_PROVIDER_FINISH,
  KEEL_EVENT_SOURCE,
  KeelClient,
  type Fetched,
} from '@globalart/keel/client';
import type { Boot, Envelope, ErrorCode } from '@globalart/keel/meta';
import {
  ATTEMPT_PREFIX,
  BUSY_DELAY_MS,
  KeelSignInState,
  keelProviders,
  type SignInAttempt,
} from '@globalart/keel/shell';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import type { Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const PATH = '/auth/callback/m-google';
const RETURNED = `${PATH}?code=co_secret&state=st_1&iss=https%3A%2F%2Faccounts.example.com`;
const SENT = {
  method: 'm-google',
  state: 'st_1',
  binder: 'bi_1',
  code: 'co_secret',
  iss: 'https://accounts.example.com',
};
const MESSAGES = {
  keel: {
    brand: 'Keel',
    shell: {
      callback: {
        title: 'Sign in',
        pending: 'Finishing the sign-in',
        back: 'Back to sign in',
        cancelled: 'The sign-in was cancelled',
        lost: 'Started in another browser',
      },
      login: { failed: 'Sign-in failed' },
      security: { title: 'Security' },
    },
  },
  auth: { error: { busy: 'Too many sign-ins at once', flow: 'Start the sign-in again' } },
};

class WatchingClient extends KeelMockClient {
  readonly seen: string[] = [];

  override boot(): Observable<Fetched<Boot> | null> {
    this.seen.push(`boot ${TestBed.inject(Location).path(true)}`);
    return super.boot();
  }

  override call<T>(func: string, params: unknown): Observable<Envelope<T>> {
    this.seen.push(`${func} ${TestBed.inject(Location).path(true)}`);
    return super.call<T>(func, params);
  }
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-callback' } };
}

function refused(key: string, code: ErrorCode = 'forbidden'): Envelope {
  return { ok: false, error: { code, key, requestId: 'req-refused' } };
}

const AUTHENTICATED = ok({ state: 'authenticated', principal: null });
const BUSY = refused('auth.error.busy', 'unavailable');

function remember(change: Partial<SignInAttempt> = {}): void {
  const attempt: SignInAttempt = {
    binder: 'bi_1',
    purpose: 'sign-in',
    method: 'm-google',
    returnTo: '/',
    until: Date.now() + 60_000,
    ...change,
  };
  localStorage.setItem(`${ATTEMPT_PREFIX}st_1`, JSON.stringify(attempt));
}

function configure(answers: Record<string, Envelope | Envelope[]>): WatchingClient {
  const boot = JSON.parse(readFileSync(join(FIXTURES, 'boot-none.json'), 'utf8')) as Boot;
  const client = new WatchingClient({
    boot: { ...boot, principal: null, dashboard: [] },
    catalogue: { lang: 'en', messages: MESSAGES },
    answers,
  });
  TestBed.configureTestingModule({
    providers: [
      ...keelProviders({ products: [] }),
      { provide: KeelClient, useValue: client },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  return client;
}

async function arrive(url: string): Promise<HTMLElement> {
  TestBed.inject(Location).go(url);
  const harness = await RouterTestingHarness.create(url);
  for (let turn = 0; turn < 5; turn += 1) {
    await new Promise((done) => setTimeout(done, 0));
    harness.detectChanges();
  }
  return harness.fixture.nativeElement as HTMLElement;
}

function callsOf(client: KeelMockClient): string[] {
  return client.calls.map((call) => call.func);
}

function alertOf(element: HTMLElement): string | null {
  return element.querySelector('[role="alert"] .text')?.textContent?.trim() ?? null;
}

describe('the return from an outside service', () => {
  let visited: jest.SpyInstance;

  beforeEach(() => localStorage.clear());

  afterEach(() => {
    jest.useRealTimers();
    TestBed.resetTestingModule();
  });

  function watchRouter(): void {
    visited = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
  }

  function targets(): string[] {
    return visited.mock.calls.map(([url]) => String(url));
  }

  it('the code leaves the address before the first request and the attempt leaves the storage before the exchange', async () => {
    remember();
    const client = configure({ [AUTH_PROVIDER_FINISH]: refused('auth.error.flow') });
    let kept: string | null = 'unread';
    const call = client.call.bind(client);
    jest.spyOn(client, 'call').mockImplementation((func, params) => {
      kept = localStorage.getItem(`${ATTEMPT_PREFIX}st_1`);
      return call(func, params);
    });
    const element = await arrive(`${RETURNED}#_=_`);
    expect(client.seen).toEqual([`boot ${PATH}`, `${AUTH_PROVIDER_FINISH} ${PATH}`]);
    expect(kept).toBeNull();
    expect(client.calls[0].params).toEqual(SENT);
    expect(TestBed.inject(Router).url).toBe(PATH);
    expect(alertOf(element)).toBe('Start the sign-in again');
    expect(element.querySelector('.back')?.getAttribute('href')).toBe('/login');
  });

  it.each([
    ['no attempt is kept', null, RETURNED],
    ['the attempt belongs to another method', { method: 'm-github' }, RETURNED],
    ['the attempt has expired', { until: 1 }, RETURNED],
    ['the page is opened without an answer', {}, PATH],
  ])('nothing is sent when %s', async (_case, attempt, url) => {
    if (attempt !== null) {
      remember(attempt);
    }
    const client = configure({});
    const element = await arrive(url);
    expect(callsOf(client)).toEqual([]);
    expect(alertOf(element)).toBe('Started in another browser');
  });

  it.each([
    ['access_denied', 'The sign-in was cancelled'],
    ['user_cancelled_authorize', 'The sign-in was cancelled'],
    ['server_error', 'Sign-in failed'],
  ])('the error %s is told in our own words', async (error, text) => {
    remember();
    const client = configure({});
    const element = await arrive(
      `${PATH}?state=st_1&error=${error}&error_description=Call%20the%20desk`,
    );
    expect(callsOf(client)).toEqual([]);
    expect(alertOf(element)).toBe(text);
    expect(element.textContent).not.toContain('Call the desk');
  });

  it.each([
    ['//evil.example', '/'],
    ['/auth/callback/x', '/'],
    ['/f/note.list?tab=all', '/f/note.list?tab=all'],
  ])('a finished sign-in with returnTo %s opens %s', async (returnTo, target) => {
    remember({ returnTo });
    configure({ [AUTH_PROVIDER_FINISH]: AUTHENTICATED });
    watchRouter();
    await arrive(RETURNED);
    expect(targets().slice(1)).toEqual([target]);
  });

  it('the second factor is asked on the login page and its challenge stays out of the address', async () => {
    remember({ returnTo: '/f/note.list' });
    configure({ [AUTH_PROVIDER_FINISH]: ok({ state: 'totp', challenge: 'ch_secret' }) });
    const element = await arrive(RETURNED);
    expect(TestBed.inject(Router).url).toBe('/login?returnTo=%2Ff%2Fnote.list');
    expect(element.querySelector('keel-login')?.getAttribute('data-step')).toBe('code');
    expect(JSON.stringify(TestBed.inject(Location).getState())).not.toContain('ch_secret');
    expect(TestBed.inject(KeelSignInState).takeChallenge()).toBeNull();
  });

  it('a linked service is confirmed and told to the security page', async () => {
    remember({ purpose: 'link' });
    const client = configure({
      [AUTH_IDENTITY_CONFIRM]: ok({ method: 'm-google', name: 'Google', label: 'a@example.com' }),
    });
    watchRouter();
    await arrive(RETURNED);
    expect(client.callsOf(AUTH_IDENTITY_CONFIRM)[0].params).toEqual(SENT);
    expect(client.callsOf(AUTH_PROVIDER_FINISH)).toHaveLength(0);
    expect(targets().slice(1)).toEqual(['/f/auth.totp.enroll']);
    expect(TestBed.inject(KeelSignInState).takeLinked()).toEqual({
      name: 'Google',
      label: 'a@example.com',
    });
  });

  it('a refused link leads back to the security page', async () => {
    remember({ purpose: 'link' });
    configure({ [AUTH_IDENTITY_CONFIRM]: refused('auth.error.flow') });
    const element = await arrive(RETURNED);
    const back = element.querySelector('.back');
    expect(back?.getAttribute('href')).toBe('/f/auth.totp.enroll');
    expect(back?.textContent?.trim()).toBe('Security');
  });

  it('a busy server is asked again with the same state three times and not a fourth', async () => {
    remember();
    const client = configure({ [AUTH_PROVIDER_FINISH]: BUSY });
    jest.useFakeTimers();
    TestBed.inject(Location).go(RETURNED);
    const harness = await RouterTestingHarness.create(RETURNED);
    expect(client.callsOf(AUTH_PROVIDER_FINISH)).toHaveLength(1);
    await jest.advanceTimersByTimeAsync(BUSY_DELAY_MS * 10);
    harness.detectChanges();
    expect(client.callsOf(AUTH_PROVIDER_FINISH).map((call) => call.params)).toEqual([
      SENT,
      SENT,
      SENT,
      SENT,
    ]);
    expect(alertOf(harness.fixture.nativeElement)).toBe('Too many sign-ins at once');
  });
});
