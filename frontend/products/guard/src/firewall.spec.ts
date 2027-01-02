import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelI18n,
  KeelRestart,
} from '@globalart/keel/client';
import type { Boot, CallError, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource, okEnvelope } from '@globalart/keel/testing';
import {
  PHX_MODAL_DATA,
  PhxModalRef,
  PhxModalService,
  PhxToastService,
  providePhoenixIcons,
} from '@globalart/phoenix-ui';
import { Subject, of, throwError, type Observable } from 'rxjs';
import {
  NODES_PORT,
  OFF,
  ON,
  ON_TRIAL,
  PORTS_DESCRIPTOR,
  SSH_PORT,
  WAITING,
} from './firewall.fixtures';
import { change } from './firewall/change';
import { GuardConsentComponent } from './firewall/consent.component';
import { GuardEditComponent } from './firewall/edit.component';
import { GuardEnableComponent } from './firewall/enable.component';
import {
  AGAIN_MS,
  FIREWALL_GET,
  FIREWALL_KEEP,
  FIREWALL_ON,
  FIREWALL_REVERT,
  HOST_BUSY,
  KEYS,
  LOCKS_OUT,
  NOT_ENTERED,
  NO_TRIAL,
  POLL_MS,
  PORT_CLOSE,
  PORT_EDIT,
  PORT_LIST,
  clock,
  closest,
  lossesOf,
  narrows,
  remaining,
  type Firewall,
} from './firewall/firewall';
import { GuardFirewallComponent } from './firewall/firewall.component';

const BOOT = JSON.parse(
  readFileSync(resolve(__dirname, '../../../../contracts/fixtures/boot.json'), 'utf8'),
) as Boot;

const APPLIED = okEnvelope({ state: 'applied', id: 't1', left: null });
const ENTERED: Firewall = { ...ON_TRIAL, trial: { ...WAITING, isEntered: true } };
const BACK: Firewall = { ...ON, rolledBack: { id: 't0', why: 'expired', canRepeat: true } };

function failed(key: string, params?: Record<string, unknown>): Envelope {
  const error: CallError = { code: 'conflict', key, params };
  return { ok: false, error };
}

function locked(): Envelope {
  return failed(LOCKS_OUT, { losses: [{ who: 'ssh', address: '192.0.2.10' }] });
}

async function pass(milliseconds = 0): Promise<void> {
  for (let round = 0; round < 3; round++) {
    TestBed.tick();
    await jest.advanceTimersByTimeAsync(0);
  }
  await jest.advanceTimersByTimeAsync(milliseconds);
  TestBed.tick();
}

async function prepare(client: KeelMockClient, providers: unknown[] = []): Promise<void> {
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KEEL_VIEW_CONTEXT, useValue: { client, params: {}, principal: null } },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      ...(providers as []),
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
}

function mock(answers: Record<string, Envelope | Envelope[]>): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [PORTS_DESCRIPTOR],
    catalogue: { lang: 'en', messages: {} },
    answers: {
      [PORT_LIST]: okEnvelope({ data: [SSH_PORT], total: 1, totals: null }),
      ...answers,
    },
  });
}

function intercept(
  client: KeelMockClient,
  reply: (func: string) => Observable<Envelope> | null,
): void {
  const answer = client.call.bind(client);
  jest.spyOn(client, 'call').mockImplementation((func, params, options) => {
    const replied = reply(func);
    return replied === null ? answer(func, params, options) : replied;
  });
}

function down(): Observable<Envelope> {
  return throwError(() => new Error('down'));
}

function told(): string[] {
  return TestBed.inject(PhxToastService)
    .toasts()
    .map((toast) => toast.text);
}

function modal() {
  return { close: jest.fn(), isOpen: true, closable: signal(true) };
}

async function render(...states: Firewall[]) {
  return show(mock({ [FIREWALL_GET]: states.map((state) => okEnvelope(state)) }));
}

async function show(client: KeelMockClient) {
  await prepare(client);
  const fixture = TestBed.createComponent(GuardFirewallComponent);
  const element: HTMLElement = fixture.nativeElement;
  const find = (selector: string) => element.querySelector<HTMLElement>(selector);
  const text = (selector: string) => find(selector)?.textContent?.trim() ?? null;
  const sent = (func: string) => client.callsOf(func).map((call) => call.params);
  await pass();
  return { client, fixture, element, find, text, sent };
}

describe('the firewall screen', () => {
  beforeEach(() => {
    jest.useFakeTimers();
    QuietEventSource.reset();
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.useRealTimers();
  });

  it('offers to turn on a firewall that is off, over the list of what listens', async () => {
    const { element, find, text } = await render(OFF);

    expect(text('[data-subtitle]')).toBe(KEYS.off);
    expect(find('button.on')).not.toBeNull();
    expect(find('button.off')).toBeNull();
    expect(element.textContent).toContain('SSH');
    expect(element.textContent).toContain('2 addresses');
    expect(find('[data-footnotes]')).not.toBeNull();
  });

  it('does not offer to turn on beside another firewall', async () => {
    const conflicts = [
      { found: 'ufw', place: null },
      { found: 'drops', place: 'ip filter INPUT' },
      { found: 'drops', place: 'ip6 filter INPUT' },
    ];
    const { find, text } = await render({ ...OFF, conflicts });

    expect(text('[data-subtitle]')).toBe(KEYS.blocked);
    expect(find('[data-foreign]')).not.toBeNull();
    expect(text('[data-also] p')).toBe(`${KEYS.foreignFound}.drops`);
    expect(find('[data-also]')?.hasAttribute('open')).toBe(false);
    expect(find('button.recheck')).not.toBeNull();
    expect(find('button.on')).toBeNull();
    expect(find('[data-footnotes]')).toBeNull();
  });

  it('offers to turn off a firewall it may not change', async () => {
    const conflicts = [{ found: 'ufw', place: null }];
    const { find } = await render({ ...ON, isManageable: false, conflicts });

    expect(find('button.off')).not.toBeNull();
    expect(find('button.recheck')).not.toBeNull();
    expect(find('button.open')).toBeNull();
    expect(find('button.on')).toBeNull();
  });

  it('repeats a change that went back under its id, once for two clicks', async () => {
    const client = mock({ [FIREWALL_GET]: okEnvelope(BACK), [FIREWALL_ON]: APPLIED });
    const { find, sent } = await show(client);

    find('button.repeat')?.click();
    find('button.repeat')?.click();
    await pass();

    expect(sent(FIREWALL_ON)).toEqual([{ again: 't0', accept: [] }]);
  });

  it('draws the card from the answer to the change when the panel is silent after it', async () => {
    const started = okEnvelope({ state: 'trial', id: 't2', left: 120 });
    const client = mock({ [FIREWALL_GET]: okEnvelope(BACK), [FIREWALL_ON]: started });
    const { find, text } = await show(client);
    intercept(client, (func) => (func === FIREWALL_GET ? down() : null));

    find('button.repeat')?.click();
    await pass(POLL_MS);

    expect(text('[data-left]')).toBe('1:58');
    expect(find('[data-state="lost"]')).not.toBeNull();
  });

  it('tells that a change got no answer and reads the state until it has it', async () => {
    const client = mock({ [FIREWALL_GET]: okEnvelope(BACK) });
    const { find } = await show(client);
    let isDown = true;
    intercept(client, (func) => (isDown || func === FIREWALL_ON ? down() : null));

    find('button.repeat')?.click();
    await pass(AGAIN_MS);
    expect(told()).toEqual([KEYS.unanswered]);
    expect(find('keel-guard-trial')).toBeNull();

    client.answer(FIREWALL_GET, okEnvelope(ON_TRIAL));
    isDown = false;
    await pass(AGAIN_MS);
    expect(find('keel-guard-trial')).not.toBeNull();
  });

  it.each([
    [HOST_BUSY, 3],
    ['guard.refused.unknown', 1],
  ])('asks for the state again only while it may still answer: %s', async (key, times) => {
    const client = mock({ [FIREWALL_GET]: okEnvelope(BACK), [FIREWALL_ON]: APPLIED });
    const { find, sent } = await show(client);
    const before = sent(FIREWALL_GET).length;
    client.answer(FIREWALL_GET, failed(key));

    find('button.repeat')?.click();
    await pass(AGAIN_MS * 2);

    expect(sent(FIREWALL_GET).length - before).toBe(times);
    expect(told()).toHaveLength(1);
  });

  it('keeps counting while the panel does not answer and takes the keep button away', async () => {
    const { client, find, text } = await render(ON_TRIAL);
    let isDown = true;
    intercept(client, () => (isDown ? down() : null));
    expect(text('[data-left]')).toBe('2:00');

    await pass(POLL_MS);
    expect(find('[data-state="lost"]')).not.toBeNull();
    expect(find('button.keep')).toBeNull();
    await pass(10_000);
    expect(text('[data-left]')).toBe('1:48');

    isDown = false;
    await pass(POLL_MS);
    expect(find('[data-state="lost"]')).toBeNull();
    expect(find('button.keep')).not.toBeNull();
  });

  it('holds the restart cover off while a trial runs', async () => {
    const { fixture } = await render(ON_TRIAL);
    const restart = TestBed.inject(KeelRestart);

    restart.expect();
    expect(restart.visible()).toBe(false);
    fixture.destroy();
    expect(restart.visible()).toBe(true);
  });

  it('lets a change be kept only after a new connection and repeats until the server saw it', async () => {
    const states = [ON_TRIAL, ON_TRIAL, ENTERED, ENTERED, ON];
    const client = mock({
      [FIREWALL_GET]: states.map((state) => okEnvelope(state)),
      [FIREWALL_KEEP]: [failed(NOT_ENTERED), failed(HOST_BUSY), okEnvelope({ isLoaded: true })],
    });
    const { find, sent } = await show(client);
    expect((find('button.keep') as HTMLButtonElement).disabled).toBe(true);

    await pass(POLL_MS);
    find('button.keep')?.click();
    await pass(AGAIN_MS);
    await pass(POLL_MS * 2);

    expect(sent(FIREWALL_KEEP)).toEqual([{ id: 't1' }, { id: 't1' }, { id: 't1' }]);
    const keys = client.callsOf(FIREWALL_KEEP).map((call) => call.options.idempotencyKey);
    expect(new Set(keys).size).toBe(3);
    expect(find('keel-guard-trial')).toBeNull();
  });

  it.each([
    ['went back', okEnvelope({ isLoaded: true }), OFF, []],
    ['was kept before', failed(NO_TRIAL), ON, [KEYS.trialKept]],
    ['is not known', null, ENTERED, [KEYS.unanswered]],
  ])(
    'stops confirming on a revert and tells when the change %s',
    async (_, reply, after, texts) => {
      const client = mock({ [FIREWALL_GET]: okEnvelope(ENTERED) });
      const { find } = await show(client);
      const kept: Subject<Envelope>[] = [];
      intercept(client, (func) => {
        if (func === FIREWALL_KEEP) {
          const one = new Subject<Envelope>();
          kept.push(one);
          return one;
        }
        return func === FIREWALL_REVERT ? (reply === null ? down() : of(reply)) : null;
      });

      find('button.keep')?.click();
      await pass();
      expect(kept.map((one) => one.observed)).toEqual([true]);
      client.answer(FIREWALL_GET, okEnvelope(after));
      find('button.revert')?.click();
      await pass(POLL_MS * 2);

      expect(kept.map((one) => one.observed)).toEqual([false]);
      expect(told()).toEqual(texts);
      expect(find('keel-guard-trial') === null).toBe(after.trial === null);
    },
  );

  it('does not promise the former rules once the change was asked to be kept', async () => {
    const { client, find, text } = await render(ENTERED);
    intercept(client, () => down());

    find('button.keep')?.click();
    await pass(POLL_MS);
    expect(text('[data-state="lost"] p.text')).toBe(KEYS.trialLostKept);
    await pass(120_000);
    expect(text('[data-state="lost"] p.text')).toBe(KEYS.trialEnded);
  });

  it.each([
    ['a revert that is done', null, KEYS.trialLostText],
    ['a final refusal to keep', 'guard.refused.disk', KEYS.trialLostText],
    ['a trial that is over', NO_TRIAL, KEYS.trialLostKept],
  ])('%s decides what the card says while nothing answers', async (_, refusal, words) => {
    const { client, find, text } = await render(ENTERED);
    intercept(client, (func) => {
      if (func === FIREWALL_REVERT) {
        return of(okEnvelope({}));
      }
      return func === FIREWALL_KEEP && refusal !== null ? of(failed(refusal)) : down();
    });

    find('button.keep')?.click();
    await pass();
    if (refusal === null) {
      find('button.revert')?.click();
    }
    await pass(POLL_MS);

    expect(text('[data-state="lost"] p.text')).toBe(words);
  });

  it('does not offer to keep a change whose time is up', async () => {
    const { find } = await render({ ...ENTERED, trial: { ...WAITING, isEntered: true, left: 0 } });

    expect((find('button.keep') as HTMLButtonElement).disabled).toBe(true);
  });

  it('counts from the moment of the request by the clock that went further', () => {
    const count = { id: 't1', left: 100, sent: { steady: 1000, wall: 50_000 } };
    expect(remaining(count, { steady: 5000, wall: 54_000 })).toBe(96);
    expect(remaining(count, { steady: 1000, wall: 80_000 })).toBe(70);
    expect(remaining(count, { steady: 31_000, wall: 20_000 })).toBe(70);
    expect(remaining(count, { steady: 500_000, wall: 50_000 })).toBe(0);

    const now = { steady: 3000, wall: 52_000 };
    const fresh = { id: 't1', left: 98.5, sent: { steady: 2000, wall: 51_000 } };
    expect(closest(count, fresh, now)).toBe(count);
    const shorter = { ...fresh, left: 60 };
    expect(closest(count, shorter, now)).toBe(shorter);
    const other = { ...fresh, id: 't2' };
    expect(closest(count, other, now)).toBe(other);
  });

  it('asks before a loss of access and repeats the change with what was agreed to', async () => {
    const client = mock({ [PORT_CLOSE]: [locked(), APPLIED] });
    await prepare(client);
    const open = jest.fn().mockReturnValue({ afterClosed: of(['ssh']) });
    const changer = {
      client,
      modals: { open } as unknown as PhxModalService,
      i18n: TestBed.inject(KeelI18n),
    };
    const isWanted = jest.fn().mockReturnValue(true);
    const request = { func: PORT_CLOSE, params: { id: 'ssh' }, entry: OFF.entry, isWanted };

    const answered = await change(changer, request);

    expect(answered?.envelope.ok).toBe(true);
    expect(client.callsOf(PORT_CLOSE).map((call) => call.params)).toEqual([
      { id: 'ssh', accept: [] },
      { id: 'ssh', accept: ['ssh'] },
    ]);
    open.mockReturnValue({ afterClosed: of(undefined) });
    client.answer(PORT_CLOSE, locked());
    expect(await change(changer, request)).toBeNull();

    open.mockClear();
    isWanted.mockReturnValue(false);
    expect(await change(changer, request)).toBeNull();
    expect(open).not.toHaveBeenCalled();
  });

  it('keeps the button of a loss disabled until it is agreed to by name', async () => {
    const close = jest.fn();
    const losses = [{ who: 'ssh', address: '192.0.2.10' }];
    await prepare(mock({}), [
      { provide: PHX_MODAL_DATA, useValue: { losses, entry: OFF.entry } },
      { provide: PhxModalRef, useValue: { close } },
    ]);
    const fixture = TestBed.createComponent(GuardConsentComponent);
    await pass();
    const element: HTMLElement = fixture.nativeElement;
    const anyway = element.querySelector('button.anyway') as HTMLButtonElement;

    expect(element.querySelector('[data-loss]')?.textContent).toContain(KEYS.loseYoursSession);
    expect(element.querySelector('[data-way]')?.textContent?.trim()).toBe(KEYS.loseStays);
    expect(anyway.disabled).toBe(true);
    fixture.componentInstance.set('ssh', true);
    await pass();
    anyway.click();
    expect(close).toHaveBeenCalledWith(['ssh']);
  });

  it('fills the form from the own rule of a row, not from what the row is open to', async () => {
    const client = mock({ [PORT_EDIT]: APPLIED });
    const ref = modal();
    const settled = jest.fn();
    const port = { ...SSH_PORT, openTo: 'everyone' as const };
    await prepare(client, [
      { provide: PHX_MODAL_DATA, useValue: { client, entry: OFF.entry, port, settled } },
      { provide: PhxModalRef, useValue: ref },
    ]);
    const fixture = TestBed.createComponent(GuardEditComponent);
    await pass();

    await fixture.componentInstance.submit();

    expect(client.callsOf(PORT_EDIT).map((call) => call.params)).toEqual([
      {
        id: 'ssh',
        revision: SSH_PORT.revision,
        openTo: 'addresses',
        addresses: ['192.0.2.10'],
        note: 'office',
        accept: [],
      },
    ]);
    expect(settled).toHaveBeenCalledTimes(1);
    expect(ref.close).toHaveBeenCalledWith(true);
  });

  it('offers to narrow the port for other servers but not to close it', async () => {
    const client = mock({});
    await prepare(client, [
      { provide: PHX_MODAL_DATA, useValue: { client, entry: OFF.entry, port: NODES_PORT } },
      { provide: PhxModalRef, useValue: modal() },
    ]);
    const fixture = TestBed.createComponent(GuardEditComponent);
    await pass();
    const element: HTMLElement = fixture.nativeElement;
    const offered = [...element.querySelectorAll('[data-choice]')];

    expect(offered.map((one) => one.getAttribute('data-choice'))).toEqual([
      'everyone',
      'addresses',
    ]);
    expect(fixture.componentInstance.choice()).toBe('everyone');
  });

  it.each([
    ['says that the port for other servers is closed', [SSH_PORT], true],
    ['asks who may reach the port for other servers', [SSH_PORT, NODES_PORT], false],
  ])('%s before it is turned on', async (_, ports, isTold) => {
    const client = mock({});
    await prepare(client, [
      { provide: PHX_MODAL_DATA, useValue: { client, entry: OFF.entry, ports } },
      { provide: PhxModalRef, useValue: modal() },
    ]);
    const fixture = TestBed.createComponent(GuardEnableComponent);
    await pass();
    const element: HTMLElement = fixture.nativeElement;
    const rows = fixture.componentInstance.rows();
    const choices = rows.map((row) => row.options.map((option) => option.value));

    expect(element.querySelector('[data-nodes]') !== null).toBe(isTold);
    expect(choices).toEqual(
      ports.map((port) =>
        port.isAlwaysOpen ? ['everyone', 'addresses'] : ['everyone', 'addresses', 'server'],
      ),
    );
  });

  it('cannot be cancelled while a change is on its way and stays open on a refusal', async () => {
    const client = mock({});
    const ref = modal();
    const settled = jest.fn();
    const data = { client, entry: OFF.entry, port: SSH_PORT, settled };
    await prepare(client, [
      { provide: PHX_MODAL_DATA, useValue: data },
      { provide: PhxModalRef, useValue: ref },
    ]);
    const answer = new Subject<Envelope>();
    intercept(client, () => answer);
    const fixture = TestBed.createComponent(GuardEditComponent);
    await pass();
    const cancel = fixture.nativeElement.querySelector('button.cancel') as HTMLButtonElement;

    const submitted = fixture.componentInstance.submit();
    await pass();
    fixture.componentInstance.cancel();
    expect([cancel.disabled, ref.closable()]).toEqual([true, false]);
    expect(ref.close).not.toHaveBeenCalled();

    answer.next(failed('guard.refused.changed'));
    await submitted;
    await pass();
    expect([cancel.disabled, ref.closable()]).toEqual([false, true]);
    expect(fixture.nativeElement.querySelector('[role="alert"]')).not.toBeNull();
    expect(settled).not.toHaveBeenCalled();
    fixture.componentInstance.cancel();
    expect(ref.close).toHaveBeenCalledWith();
  });

  it('names a trial only for a change that can close something', () => {
    expect(narrows(SSH_PORT, 'server', [])).toBe(true);
    expect(narrows(SSH_PORT, 'addresses', ['192.0.2.10', '192.0.2.11'])).toBe(false);
    expect(narrows(SSH_PORT, 'addresses', ['192.0.2.11'])).toBe(true);
    expect(narrows(SSH_PORT, 'everyone', [])).toBe(false);
    expect(narrows({ ...SSH_PORT, openTo: 'server' }, 'addresses', ['192.0.2.11'])).toBe(false);
  });

  it('reads the losses of a refusal and no others', () => {
    const junk = { losses: [{ who: 'root', address: null }, 7, { who: 'nodes', address: null }] };

    expect(lossesOf({ code: 'conflict', key: LOCKS_OUT, params: junk })).toEqual([
      { who: 'nodes', address: null },
    ]);
    expect(lossesOf({ code: 'conflict', key: NOT_ENTERED, params: junk })).toEqual([]);
    expect(clock(61.2)).toBe('1:02');
  });
});
