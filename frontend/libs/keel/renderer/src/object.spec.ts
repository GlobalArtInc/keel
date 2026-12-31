import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  EMPTY_VALUE,
  INVALIDATE_DEBOUNCE_MS,
  KeelNavigation,
  KeelObjectComponent,
  KeelScreenComponent,
  objectRows,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject, throwError } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const DUMP = resolve(__dirname, '../../../../../contracts/dump');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const GET = load<Descriptor>('descriptors/keel.account.get.json');
const ENABLE = load<Descriptor>('descriptors/keel.product.enable.json');
const CHECK = JSON.parse(
  readFileSync(join(DUMP, 'admin/functions/update.check.json'), 'utf8'),
) as Descriptor;
const FIXTURE = load<Boot>('boot.json');
const PRINCIPAL = FIXTURE.principal ?? null;
const BOOT: Boot = {
  ...FIXTURE,
  principal: PRINCIPAL === null ? null : { ...PRINCIPAL, lang: 'en-GB', tz: 'Asia/Tokyo' },
};
const ID = '01J8A0000000000000000000A2';

const ACCOUNT = {
  id: ID,
  kind: 'client',
  parentId: null,
  path: '01J8A0000000000000000000A1.01J8A0000000000000000000A2',
  state: 'active',
  externalId: 'crm-7',
  origin: null,
  createdAt: '2026-09-13T08:30:00Z',
  updatedAt: '2026-09-13T09:45:00Z',
};

const ACCOUNT_CHANGED = {
  id: ID,
  seq: 1,
  type: 'keel.account.changed',
  at: ACCOUNT.updatedAt,
  instanceId: ID,
  module: 'keel',
};

const STATUS = {
  running: '0.1.0',
  runningContract: 1,
  channel: 'stable',
  channelUrl: 'https://dl.globalart.hu/keel/',
  available: '0.2.0',
  notes: 'Second release',
  minUpgradeFrom: '0.1.0',
  contract: 1,
  upToDate: false,
  allowed: true,
  blockedBy: null,
  previous: null,
};

const MESSAGES = {
  update: {
    action: { apply: 'Update', refresh: 'Check again', rollback: 'Roll back' },
    check: { title: 'Updates' },
    available: 'Version {available} is available on the {channel} channel',
    channel: { stable: 'Stable', beta: 'Beta' },
    column: {
      running: 'Running version',
      available: 'Available version',
      channel: 'Channel',
      allowed: 'Update allowed',
      previous: 'Previous version',
    },
  },
  keel: {
    id: 'Id',
    kind: 'Kind',
    state: 'State',
    createdAt: 'Created',
    updatedAt: 'Updated',
    column: { origin: 'Origin' },
    value: { true: 'Yes', false: 'No' },
    action: { retry: 'Retry' },
    error: {
      not_found: 'Not found',
      forbidden: 'You are not allowed to do this',
      request: '{message} (request {id})',
    },
    account: {
      id: 'Account',
      column: { parentId: 'Parent', path: 'Path', externalId: 'External id' },
      state: { active: 'Active', suspended: 'Suspended' },
    },
    product: {
      state: { enabled: 'Enabled', disabled: 'Disabled' },
      column: { id: 'Product', state: 'State' },
    },
  },
};

function answer(data: unknown, requestId = 'req-get'): Envelope {
  return { ok: true, data, meta: { requestId } };
}

async function render(
  client: KeelMockClient,
  params: Record<string, unknown>,
  descriptor: Descriptor = GET,
): Promise<ComponentFixture<KeelObjectComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelObjectComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelObjectComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.componentRef.setInput('params', params);
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
  return fixture;
}

const GONE: Envelope = { ok: false, error: { code: 'not_found', key: 'keel.error.not_found' } };

async function watch(client: KeelMockClient) {
  QuietEventSource.reset();
  const watched: Descriptor = {
    ...CHECK,
    ui: { ...CHECK.ui, title: 'update.check.title', invalidate_on: ['keel.account.*'] },
  };
  const fixture = await render(client, { id: ID }, watched);
  const gone = jest.fn();
  fixture.componentInstance.gone.subscribe(gone);
  TestBed.inject(KeelEvents).subscribe();
  const settle = async (): Promise<void> => {
    await fixture.whenStable();
    fixture.detectChanges();
  };
  const changed = async (): Promise<void> => {
    QuietEventSource.last()?.emit('data.invalidate', ACCOUNT_CHANGED);
    await new Promise((done) => setTimeout(done, INVALIDATE_DEBOUNCE_MS + 50));
    await settle();
  };
  const element: HTMLElement = fixture.nativeElement;
  const buttons = () =>
    [...element.querySelectorAll('phx-page-header button[data-action]')].map((button) =>
      button.getAttribute('data-action'),
    );
  return { fixture, element, gone, changed, settle, buttons };
}

function held(client: KeelMockClient): Subject<Envelope>[] {
  const reads: Subject<Envelope>[] = [];
  jest.spyOn(client, 'call').mockImplementation(() => {
    const read = new Subject<Envelope>();
    reads.push(read);
    return read;
  });
  return reads;
}

function answered(read: Subject<Envelope> | undefined, envelope: Envelope): void {
  read?.next(envelope);
  read?.complete();
}

function mocked(...answers: Envelope[]): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'update.check': answers },
  });
}

function props(element: HTMLElement): [string, string][] {
  return [...element.querySelectorAll('phx-prop')].map((prop) => [
    prop.querySelector('.label-text')?.textContent?.trim() ?? '',
    prop.querySelector('.value-text')?.textContent?.trim() ?? '',
  ]);
}

describe('keel-object', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a get descriptor renders its result as a property list, the dates in the principal language and zone', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'keel.account.get': answer(ACCOUNT) },
    });
    const fixture = await render(client, { id: ID });
    const element: HTMLElement = fixture.nativeElement;
    expect(client.calls).toEqual([{ func: 'keel.account.get', params: { id: ID }, options: {} }]);
    expect(element.getAttribute('data-phase')).toBe('loaded');
    expect(element.querySelector('phx-prop-list')).not.toBeNull();
    expect(props(element)).toEqual([
      ['Account', ID],
      ['Kind', 'client'],
      ['Parent', EMPTY_VALUE],
      ['Path', ACCOUNT.path],
      ['State', 'active'],
      ['External id', 'crm-7'],
      ['Origin', EMPTY_VALUE],
      ['Created', '13 Sept 2026, 17:30'],
      ['Updated', '13 Sept 2026, 18:45'],
    ]);
    expect(
      [...element.querySelectorAll('phx-prop')].map((prop) => prop.getAttribute('data-path')),
    ).toEqual([
      'id',
      'kind',
      'parentId',
      'path',
      'state',
      'externalId',
      'origin',
      'createdAt',
      'updatedAt',
    ]);
  });

  it('a list of several items stands in a column, a single one reads as text and an absent value is a muted dash', async () => {
    const listed: Descriptor = {
      ...GET,
      result: {
        type: 'object',
        properties: {
          domains: { type: 'array', items: { type: 'string' } },
          tags: { type: 'array', items: { type: 'string' } },
          failure: { type: ['string', 'null'] },
        },
      },
    };
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.account.get': answer({ domains: ['a.org', 'b.org'], tags: ['edge'], failure: null }),
      },
    });
    const fixture = await render(client, { id: ID }, listed);
    const element: HTMLElement = fixture.nativeElement;
    const shown = (path: string) => element.querySelector(`phx-prop[data-path="${path}"]`);
    expect(
      [...(shown('domains')?.querySelectorAll('li') ?? [])].map((item) => item.textContent),
    ).toEqual(['a.org', 'b.org']);
    expect(shown('tags')?.querySelector('li')).toBeNull();
    expect(shown('tags')?.querySelector('.value-text')?.textContent?.trim()).toBe('edge');
    expect(shown('failure')?.querySelector('.blank')?.textContent).toBe(EMPTY_VALUE);
  });

  it('a failed read shows the error with its request id and retries on demand', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.account.get': [
          {
            ok: false,
            error: { code: 'forbidden', key: 'keel.error.forbidden', requestId: 'req-7' },
          },
          answer(ACCOUNT),
        ],
      },
    });
    const fixture = await render(client, { id: ID });
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('failed');
    const error = element.querySelector('phx-error');
    expect(error?.querySelector('.title')).toBeNull();
    expect(error?.querySelector('.text')?.textContent?.trim()).toBe(
      'You are not allowed to do this (request req-7)',
    );
    const retry = error?.querySelector<HTMLButtonElement>('button');
    expect(retry?.textContent?.trim()).toBe('Retry');
    retry?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(client.callsOf('keel.account.get')).toHaveLength(2);
    expect(element.getAttribute('data-phase')).toBe('loaded');
    expect(props(element)[0]).toEqual(['Account', ID]);
  });

  it('a titled get shows its header with the actions its result allows and opens their screens', async () => {
    const confirm = { apply_known: 'From {running} to {available}?' };
    const messages = { ...MESSAGES, update: { ...MESSAGES.update, confirm } };
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages },
      answers: {
        'update.check': [answer(STATUS), answer({ ...STATUS, allowed: false, previous: '0.0.9' })],
      },
    });
    const fixture = await render(client, {}, CHECK);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-page-header h1')?.textContent?.trim()).toBe('Updates');
    const buttons = () =>
      [...element.querySelectorAll<HTMLButtonElement>('phx-page-header button[data-action]')].map(
        (button) => [button.getAttribute('data-action'), button.textContent?.trim()],
      );
    expect(buttons()).toEqual([
      ['apply', 'Update'],
      ['refresh', 'Check again'],
    ]);
    expect(props(element).slice(0, 3)).toEqual([
      ['Running version', '0.1.0'],
      ['update.runningContract', '1'],
      ['Channel', 'Stable'],
    ]);
    expect(props(element).map(([label]) => label)).toContain('Available version');

    const router = TestBed.inject(Router);
    const navigated = jest.spyOn(router, 'navigateByUrl').mockResolvedValue(true);
    element.querySelector<HTMLButtonElement>('button[data-action="apply"]')?.click();
    expect(navigated).toHaveBeenCalledWith('/f/update.apply', {
      state: {
        keelFacts: { screen: 'update.apply', facts: { running: '0.1.0', available: '0.2.0' } },
      },
    });

    element.querySelector<HTMLButtonElement>('button[data-action="refresh"]')?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(client.callsOf('update.check')).toHaveLength(2);
    expect(buttons()).toEqual([
      ['rollback', 'Roll back'],
      ['refresh', 'Check again'],
    ]);
    element.querySelector<HTMLButtonElement>('button[data-action="rollback"]')?.click();
    expect(navigated).toHaveBeenLastCalledWith('/f/update.rollback');
    expect(element.querySelector('phx-page-header')).not.toBeNull();
  });

  it('a get without a screen title renders no header', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'keel.account.get': answer(ACCOUNT) },
    });
    const fixture = await render(client, { id: ID });
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-page-header')).toBeNull();
  });

  it('a multi-line text value is shown whole under its label, a one-line one stays in the row', async () => {
    const lines = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'update.check': answer({ ...STATUS, notes: 'First line\n\n- second' }) },
    });
    const multi = await render(lines, {}, CHECK);
    expect(multi.nativeElement.querySelector('[data-path="notes"] [data-lines]')?.textContent).toBe(
      'First line\n\n- second',
    );
    TestBed.resetTestingModule();
    const single = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'update.check': answer(STATUS) },
    });
    const one = await render(single, {}, CHECK);
    expect(one.nativeElement.querySelector('[data-path="notes"]')).not.toBeNull();
    expect(one.nativeElement.querySelector('[data-lines]')).toBeNull();
  });

  it('the screen renders a get descriptor through the object renderer', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [GET],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'keel.account.get': answer(ACCOUNT) },
    });
    TestBed.configureTestingModule({
      imports: [KeelScreenComponent],
      providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    const fixture = TestBed.createComponent(KeelScreenComponent);
    fixture.componentRef.setInput('func', 'keel.account.get');
    fixture.componentRef.setInput('params', { id: ID });
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('keel-object')?.getAttribute('data-object')).toBe(
      'keel.account.get',
    );
    expect(props(element)).toHaveLength(9);
    expect(client.calls[0].params).toEqual({ id: ID });
  });

  it('a get that names events reads again on one without a loader and says when its object is gone', async () => {
    QuietEventSource.reset();
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.account.get': [
          answer(ACCOUNT),
          answer({ ...ACCOUNT, externalId: 'crm-8' }),
          { ok: false, error: { code: 'not_found', key: 'keel.error.not_found' } },
        ],
      },
    });
    const watched: Descriptor = {
      ...GET,
      ui: { title: 'update.check.title', invalidate_on: ['keel.account.*'] },
    };
    const gone = jest.fn();
    const fixture = await render(client, { id: ID }, watched);
    fixture.componentInstance.gone.subscribe(gone);
    TestBed.inject(KeelEvents).subscribe();
    const changed = async (): Promise<void> => {
      QuietEventSource.last()?.emit('data.invalidate', ACCOUNT_CHANGED);
      await new Promise((done) => setTimeout(done, INVALIDATE_DEBOUNCE_MS + 50));
      await fixture.whenStable();
      fixture.detectChanges();
    };
    const element: HTMLElement = fixture.nativeElement;

    await changed();
    expect(props(element)).toContainEqual(['External id', 'crm-8']);
    expect(gone).not.toHaveBeenCalled();

    await changed();
    expect(gone).toHaveBeenCalledTimes(1);
    TestBed.inject(KeelEvents).close();
  });

  it('a background read that fails keeps the card and its actions, a forbidden one takes them away', async () => {
    const client = mocked(
      answer(STATUS),
      { ok: false, error: { code: 'internal', key: 'keel.error.internal' } },
      { ok: false, error: { code: 'rate_limited', key: 'keel.error.rate_limited' } },
      { ok: false, error: { code: 'forbidden', key: 'keel.error.forbidden' } },
    );
    const { element, changed, buttons } = await watch(client);
    const shown = props(element);
    const offered = buttons();
    const call = jest.spyOn(client, 'call');
    call.mockReturnValueOnce(throwError(() => new Error('offline')));

    for (const failure of ['network', 'internal', 'rate_limited']) {
      await changed();
      expect([failure, element.getAttribute('data-phase')]).toEqual([failure, 'loaded']);
      expect(props(element)).toEqual(shown);
      expect(buttons()).toEqual(offered);
    }
    await changed();
    expect(call).toHaveBeenCalledTimes(4);
    expect(element.getAttribute('data-phase')).toBe('failed');
    expect(buttons()).toEqual([]);
    TestBed.inject(KeelEvents).close();
  });

  it('a first read that finds nothing shows it and does not leave', async () => {
    const { fixture, element, gone, changed } = await watch(mocked(GONE));
    fixture.componentRef.setInput('leaves', true);
    await changed();
    expect(element.getAttribute('data-phase')).toBe('failed');
    expect(element.querySelector('phx-error .text')?.textContent?.trim()).toBe('Not found');
    expect(gone).not.toHaveBeenCalled();
    TestBed.inject(KeelEvents).close();
  });

  it('a card that leaves once its object is gone never shows that it was not found', async () => {
    const { fixture, element, gone, changed } = await watch(mocked(answer(STATUS), GONE));
    fixture.componentRef.setInput('leaves', true);
    const shown = props(element);
    await changed();
    expect(gone).toHaveBeenCalledTimes(1);
    expect(element.getAttribute('data-phase')).toBe('loaded');
    expect(element.querySelector('phx-error')).toBeNull();
    expect(props(element)).toEqual(shown);
    TestBed.inject(KeelEvents).close();
  });

  it('events do not cancel a read in flight, one more read follows it however many came', async () => {
    const client = mocked(answer(STATUS));
    const { element, changed, settle } = await watch(client);
    const reads = held(client);

    await changed();
    await changed();
    await changed();
    expect(reads).toHaveLength(1);
    expect(reads[0]?.observed).toBe(true);

    answered(reads[0], answer({ ...STATUS, running: '0.2.0' }));
    await settle();
    expect(props(element)[0]?.[1]).toBe('0.2.0');
    expect(reads).toHaveLength(2);

    answered(reads[1], answer({ ...STATUS, running: '0.3.0' }));
    await settle();
    expect(props(element)[0]?.[1]).toBe('0.3.0');
    expect(reads).toHaveLength(2);
    TestBed.inject(KeelEvents).close();
  });

  it('other parameters cancel the read in flight', async () => {
    const client = mocked(answer(STATUS));
    const { fixture, element, changed, settle } = await watch(client);
    const reads = held(client);

    await changed();
    fixture.componentRef.setInput('params', { id: 'other' });
    fixture.detectChanges();
    await settle();
    expect(reads).toHaveLength(2);
    expect(reads[0]?.observed).toBe(false);
    expect(element.getAttribute('data-phase')).toBe('loading');
    TestBed.inject(KeelEvents).close();
  });

  it('a shown screen goes to the one after it once its object is gone, a parked one when it is shown again', async () => {
    QuietEventSource.reset();
    const watched: Descriptor = {
      ...GET,
      ui: {
        title: 'update.check.title',
        invalidate_on: ['keel.account.*'],
        after: { function: 'keel.account.list' },
      },
    };
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [watched],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.account.get': [
          answer(ACCOUNT),
          { ok: false, error: { code: 'not_found', key: 'keel.error.not_found' } },
        ],
      },
    });
    TestBed.configureTestingModule({
      imports: [KeelScreenComponent],
      providers: [
        providePhoenixIcons(),
        provideRouter([]),
        { provide: KeelClient, useValue: client },
        {
          provide: KEEL_EVENT_SOURCE,
          useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
        },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    const replace = jest.spyOn(TestBed.inject(KeelNavigation), 'replace').mockResolvedValue(true);
    const fixture = TestBed.createComponent(KeelScreenComponent);
    fixture.componentRef.setInput('func', 'keel.account.get');
    const settled = async (): Promise<void> => {
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      await fixture.whenStable();
    };
    await settled();
    TestBed.inject(KeelEvents).subscribe();
    fixture.componentInstance.park();
    QuietEventSource.last()?.emit('data.invalidate', ACCOUNT_CHANGED);
    await new Promise((done) => setTimeout(done, INVALIDATE_DEBOUNCE_MS + 50));
    await settled();
    expect(client.callsOf('keel.account.get')).toHaveLength(2);
    expect(replace).not.toHaveBeenCalled();
    const card = (fixture.nativeElement as HTMLElement).querySelector('keel-object');
    expect(card?.getAttribute('data-phase')).toBe('loaded');

    fixture.componentInstance.resume();
    await settled();
    expect(replace).toHaveBeenCalledWith({ screen: 'keel.account.list', params: {} });
    TestBed.inject(KeelEvents).close();
  });

  it('an empty value with a badge is a plain muted dash without the plate', async () => {
    const descriptor: Descriptor = {
      ...GET,
      result: {
        type: 'object',
        properties: {
          available: { type: ['string', 'null'], 'x-ui': { badge: 'tone' } },
          lastFailure: { type: ['string', 'null'], 'x-ui': { badge: 'tone' } },
          tone: { type: 'string' },
        },
      },
    };
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.account.get': answer({ available: '0.6.1', lastFailure: null, tone: 'info' }),
      },
    });
    const fixture = await render(client, { id: ID }, descriptor);
    const element: HTMLElement = fixture.nativeElement;
    const [available, failure] = [...element.querySelectorAll('phx-prop')];
    expect(available?.querySelector('.badge')?.textContent).toBe('0.6.1');
    expect(failure?.querySelector('.badge')).toBeNull();
    expect(failure?.querySelector('.blank')?.textContent).toBe(EMPTY_VALUE);
    expect(failure?.querySelector('.value-text')?.textContent?.trim()).toBe(EMPTY_VALUE);
  });
});

describe('objectRows', () => {
  it('leaves the title of a task out whole and keeps an object that has more than its two fields', () => {
    const title = { type: 'object', properties: { key: {}, params: {} } };
    const descriptor: Descriptor = {
      ...GET,
      result: { type: 'object', properties: { id: { type: 'string' }, title, other: title } },
    };
    const value = { key: 'containers.task.container.restart', params: { name: 'nginx' } };
    const rows = objectRows(descriptor, { id: ID, title: value, other: { ...value, extra: 1 } });
    expect(rows.map((row) => row.path)).toEqual(['id', 'other.key', 'other.params']);
  });

  it('reads the share and the tone of a value from the sibling fields its x-ui names and leaves those fields out', () => {
    const usage: Descriptor = {
      ...ENABLE,
      name: 'host.usage.get',
      result: {
        type: 'object',
        properties: {
          memory: { type: 'string', 'x-ui': { meter: 'share' } },
          share: { type: 'number' },
          available: { type: 'string', 'x-ui': { badge: 'tone' } },
          tone: { type: 'string' },
        },
      },
    };
    const rows = objectRows(usage, { memory: '1 GiB', share: 1.4, available: '0.6.1', tone: '' });
    expect(rows.map((row) => row.path)).toEqual(['memory', 'available']);
    expect(rows[0]).toMatchObject({ meter: 1, tone: null });
    expect(rows[1]).toMatchObject({ meter: null, tone: 'neutral' });
  });

  it('walks the result schema in order, flattens nested objects and types the values', () => {
    const rows = objectRows(ENABLE, { id: 'dns', state: 'enabled', changed: true, restart: false });
    expect(rows).toEqual([
      {
        path: 'id',
        labelKey: 'keel.product.id',
        columnKey: 'keel.product.column.id',
        value: { kind: 'text', text: 'dns' },
        meter: null,
        tone: null,
      },
      {
        path: 'state',
        labelKey: 'keel.product.state',
        columnKey: 'keel.product.column.state',
        value: { kind: 'enum', value: 'enabled', labelKey: 'keel.product.state.enabled' },
        meter: null,
        tone: null,
      },
      {
        path: 'changed',
        labelKey: 'keel.product.changed',
        columnKey: 'keel.product.column.changed',
        value: { kind: 'boolean', value: true },
        meter: null,
        tone: null,
      },
      {
        path: 'restart',
        labelKey: 'keel.product.restart',
        columnKey: 'keel.product.column.restart',
        value: { kind: 'boolean', value: false },
        meter: null,
        tone: null,
      },
    ]);
    const nested: Descriptor = {
      ...ENABLE,
      name: 'dns.zone.get',
      result: {
        type: 'object',
        properties: {
          name: { type: 'string' },
          soa: {
            type: 'object',
            properties: {
              primary: { type: 'string' },
              serial: { type: 'integer' },
            },
          },
          tags: { type: 'array', items: { type: 'string' } },
          extra: { type: 'object' },
          missing: { type: 'string' },
        },
      },
    };
    expect(
      objectRows(nested, {
        name: 'a.org',
        soa: { primary: 'ns1.a.org', serial: 2026091301 },
        tags: ['prod', 'eu'],
        extra: { ttl: 300 },
        unknown: 'ignored',
      }).map((row) => [row.path, row.labelKey, row.value]),
    ).toEqual([
      ['name', 'dns.zone.name', { kind: 'text', text: 'a.org' }],
      ['soa.primary', 'dns.zone.soa.primary', { kind: 'text', text: 'ns1.a.org' }],
      ['soa.serial', 'dns.zone.soa.serial', { kind: 'text', text: '2026091301' }],
      ['tags', 'dns.zone.tags', { kind: 'list', items: ['prod', 'eu'] }],
      ['extra', 'dns.zone.extra', { kind: 'json', text: '{"ttl":300}' }],
      ['missing', 'dns.zone.missing', { kind: 'empty' }],
    ]);
    expect(
      objectRows(nested, { name: 'a.org', tags: [], extra: {} }).map((row) => [
        row.path,
        row.value,
      ]),
    ).toEqual([
      ['name', { kind: 'text', text: 'a.org' }],
      ['tags', { kind: 'empty' }],
      ['extra', { kind: 'empty' }],
      ['missing', { kind: 'empty' }],
    ]);
  });
});
