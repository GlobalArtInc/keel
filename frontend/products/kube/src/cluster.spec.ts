import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelDates, KeelEvents, KeelI18n, KeelRestart } from '@globalart/keel/client';
import type { Descriptor, Envelope, Event as KeelEvent, Messages } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation, KeelTasks } from '@globalart/keel/renderer';
import { KeelMockClient, mergeMessages } from '@globalart/keel/testing';
import {
  PhxConfirmService,
  PhxToastService,
  providePhoenixIcons,
  type PhxConfirmOptions,
  type PhxConfirmRef,
} from '@globalart/phoenix-ui';
import { PhxChartComponent } from '@globalart/phoenix-ui/chart';
import { Subject, type Observable } from 'rxjs';
import {
  CLUSTER_DELETE,
  CLUSTER_EDIT,
  CLUSTER_LOAD,
  CLUSTER_OVERVIEW,
  CLUSTER_RECHECK,
  LOAD_EVERY_MS,
  type AccessLevel,
  type AccountView,
  type ClusterPage,
  type GrantedView,
} from './cluster/cluster';
import { KubeClusterComponent } from './cluster/cluster.component';
import {
  DENIED,
  EMPTY_LOAD,
  FULL,
  FUNCTIONS,
  LOAD,
  NARROWED,
  NO_METRICS,
  PROBLEM_TEXTS,
  REFUSED_FILE,
  SILENT,
  UNCHECKED,
  WAITING,
  node,
  offered,
} from './cluster/cluster.fixtures';
import { accessRows, accessState, measured, type AccessState } from './cluster/format';
import { CREATE } from './object-create/create';
import { CLUSTER_RIGHTS } from './rights/rights';
import { DATE, TIME } from './shared/time';

const EN = resolve(__dirname, '../../../../products/kube/crates/kube-clusters/i18n/en.json');

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

type RightsCase = [AccessLevel, string[], boolean, string[]];

type LeftCase = [AccessLevel, string[], GrantedView, string[]];

type StateCase = [boolean, boolean | null | undefined, boolean, AccessState];

const STATES: StateCase[] = [
  [true, true, true, 'yes'],
  [true, false, true, 'waiting'],
  [true, false, false, 'refused'],
  [true, null, true, 'unchecked'],
  [true, undefined, false, 'unchecked'],
  [false, true, true, 'extra'],
  [false, true, false, 'extra'],
  [false, false, true, 'no'],
  [false, null, true, 'no'],
];

const RIGHTS: RightsCase[] = [
  ['view', [], false, ['see:yes', 'change:no', 'secrets:no', 'terminal:no']],
  [
    'view',
    ['shop'],
    true,
    ['see:yes', 'seeElsewhere:no', 'change:no', 'secrets:yes', 'terminal:no'],
  ],
  ['work', [], false, ['see:yes', 'change:yes', 'secrets:no', 'terminal:no']],
  [
    'full',
    ['shop'],
    false,
    ['see:yes', 'change:yes', 'changeElsewhere:no', 'secrets:no', 'terminal:no'],
  ],
];

const LEFT: LeftCase[] = [
  [
    'work',
    [],
    { change: true, everything: true },
    ['see:yes', 'change:yes', 'all:extra', 'secrets:no', 'terminal:no'],
  ],
  [
    'full',
    ['shop'],
    { change: true, secrets: true, terminal: true, everything: true, elsewhere: true },
    [
      'see:yes',
      'change:yes',
      'changeElsewhere:extra',
      'all:extra',
      'secrets:extra',
      'terminal:extra',
    ],
  ],
  [
    'full',
    ['shop'],
    { change: true, secrets: true, terminal: true, everything: false, elsewhere: false },
    ['see:yes', 'change:yes', 'changeElsewhere:no', 'secrets:no', 'terminal:no'],
  ],
  [
    'view',
    ['shop'],
    { change: false, everything: false, elsewhere: true },
    ['see:yes', 'seeElsewhere:extra', 'change:no', 'secrets:no', 'terminal:no'],
  ],
  [
    'work',
    ['shop'],
    { change: true, everything: null, elsewhere: null },
    ['see:yes', 'change:yes', 'changeElsewhere:no', 'secrets:no', 'terminal:no'],
  ],
];

interface Setup {
  answers?: Record<string, Envelope | Envelope[]>;
  descriptors?: Descriptor[];
  namespaces?: string;
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  page: ClusterPage,
  { answers = {}, descriptors = FUNCTIONS, namespaces }: Setup = {},
) {
  const messages = mergeMessages(JSON.parse(readFileSync(EN, 'utf8')) as Messages, PROBLEM_TEXTS);
  const client = new KeelMockClient({
    answers: { [CLUSTER_OVERVIEW]: ok(page), [CLUSTER_LOAD]: ok(LOAD), ...answers },
    descriptors,
    catalogue: { lang: 'en', messages },
  });
  const events = new Subject<KeelEvent>();
  const screen = jest.fn().mockResolvedValue(true);
  TestBed.configureTestingModule({
    imports: [KubeClusterComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: {} },
      { provide: KeelNavigation, useValue: { screen, leave: jest.fn() } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: page.id, namespaces } } },
    ],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KubeClusterComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const text = (selector: string) => find(selector)?.textContent?.replace(/\s+/g, ' ').trim();
  const chart = () =>
    fixture.debugElement.query(By.directive(PhxChartComponent))?.componentInstance as
      PhxChartComponent | undefined;
  const component = fixture.componentInstance;
  return { client, events, screen, fixture, element, find, text, chart, component };
}

describe('the page of a cluster', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    jest.useRealTimers();
  });

  it('asks for the chosen namespaces and says what is counted in them and what is left', async () => {
    const { client, text } = await render(NARROWED, { namespaces: 'data,shop,web' });

    expect(client.callsOf(CLUSTER_OVERVIEW)[0].params).toEqual({
      cluster: 'kc_1',
      namespaces: 'data,shop,web',
    });
    expect(text('.problems .description')).toBe('Showing 3 chosen namespaces');
    expect(text('.problems .elsewhere')).toBe('2 more in other namespaces');
    expect(text('.events .description')).toBe('Showing 3 chosen namespaces');
    expect(text('.ready')).toBe('4 problems');
    expect(text('[data-row="nodes"]')).toBe('4 of 4 ready');
    expect(text('[data-row="workloads"]')).toContain('Showing 3 chosen namespaces');
    expect(text('[data-row="pods"]')).toBe('12 in 3 namespaces');
  });

  it('claims no good news for the namespaces that are not chosen', async () => {
    const { text } = await render({ ...NARROWED, problems: [] });

    expect(text('.problems .none')).toBe('No problems in the chosen namespaces');
    TestBed.resetTestingModule();

    const silent = await render({ ...SILENT, problems: [], elsewhere: 2 });
    expect(silent.text('.problems .none')).toBe('No problems in what Keel saw last');
  });

  it('shows the cluster, its problems and what Keel may do', async () => {
    const { find, text, element, screen } = await render(FULL);

    expect(text('.place')).toBe('Kubernetes 1.34.2 · 198.51.100.50');
    expect(text('.ready')).toBe('2 problems');
    expect(text('.problems li')).toContain('checkout: 2 of 3 pods are ready');
    expect(text('.problems .advice')).toContain('Raise its limit');
    expect(text('[data-row="nodes"]')).toBe('4 of 4 ready');
    expect(text('[data-row="pods"]')).toBe('42 of 440, with the system ones');
    expect(text('[data-row="managed"]')).toBe('Flux, 6 of 7 workloads');
    expect(find('keel-kube-card .description, .elsewhere')).toBeNull();
    expect(text('.may [data-row="change"]')).toContain(
      'Change workloads and their settings in shop and data Yes',
    );
    expect(text('.may [data-row="secrets"]')).toContain('See values of Secrets No');
    expect(element.querySelectorAll('[data-node]')).toHaveLength(4);
    expect(text('.events tbody tr')).toContain('checkout: a pod was stopped, out of memory');
    find<HTMLButtonElement>('.problems button.name')?.click();
    expect(screen).toHaveBeenCalledWith({ screen: 'kube.workload.get', params: { id: 'wl_1' } });
  });

  it('offers to create objects from YAML beside Edit and only to who may call it', async () => {
    const descriptors = [
      ...FUNCTIONS.filter((entry) => entry.name === CLUSTER_EDIT),
      ...offered(CREATE),
    ];
    const owner = await render(FULL, { descriptors });
    expect(owner.text('button.edit + button.create-yaml')).toBe('Create from YAML');
    expect(owner.find('.buttons.tight button.more-actions')).not.toBeNull();
    owner.find<HTMLButtonElement>('button.create-yaml')?.click();
    expect(owner.screen).toHaveBeenCalledWith({ screen: CREATE, params: { cluster: FULL.id } });
    TestBed.resetTestingModule();

    const other = await render(FULL);
    expect(other.find('button.create-yaml')).toBeNull();
  });

  it.each([
    [{ shown: null, read: 20, total: 24 }, 'Reads 20 of 24 namespaces'],
    [{ shown: null, read: 20, total: null }, 'Reads 20 namespaces'],
    [{ shown: null, read: 1, total: null }, 'Reads 1 namespace'],
    [{ shown: null, read: 0, total: 24 }, 'Reads 0 of 24 namespaces'],
    [{ shown: null, read: 24, total: 24 }, undefined],
    [{ shown: null, read: null, total: 24 }, undefined],
    [{ shown: null, read: null, total: null }, undefined],
  ])('says how many namespaces Keel reads: %j', async (namespaces, line) => {
    const { text } = await render({ ...FULL, namespaces });

    expect(text('.reads span')).toBe(line);
  });

  it('leads from the namespaces that are read to the settings of who may change them', async () => {
    const page = { ...FULL, namespaces: { shown: null, read: 20, total: 24 } };
    const owner = await render(page);
    owner.find<HTMLButtonElement>('button.change-reads')?.click();
    expect(owner.screen).toHaveBeenCalledWith({
      screen: 'kube.cluster.edit',
      params: { id: page.id },
    });
    TestBed.resetTestingModule();

    const reader = await render(page, {
      descriptors: FUNCTIONS.filter((entry) => entry.name !== CLUSTER_EDIT),
    });
    expect(reader.text('.reads')).toBe('Reads 20 of 24 namespaces');
    expect(reader.find('button.change-reads')).toBeNull();
  });

  it('shows the first ten nodes', async () => {
    const rows = Array.from({ length: 12 }, (_, index) => node(`n-${index}`));
    const { element, text } = await render({ ...FULL, nodes: { rows, ready: 12, total: 24 } });

    expect(element.querySelectorAll('[data-node]')).toHaveLength(10);
    expect(text('.nodes .shown')).toBe('Shown: 10 of 24');
  });

  it('offers only what the panel has', async () => {
    const { find } = await render(FULL, { descriptors: [] });

    for (const selector of [
      'button.edit',
      'button.create-yaml',
      'button.recheck',
      'button.disconnect',
      'button.change-access',
      'button.open-nodes',
      'button.open-events',
      '.problems button.name',
    ]) {
      expect(find(selector)).toBeNull();
    }
  });

  it('keeps what it knows of a silent cluster and says that live parts have no data', async () => {
    const { text, find, chart } = await render(SILENT);

    expect(text('.silent')).toContain('The cluster cannot be reached. Shown is what Keel saw at');
    expect(text('.ready')).toBe('Not answering');
    expect(text('.nodes .why')).toBe('No data while the cluster does not answer');
    expect(text('.events .why')).toBe('No data while the cluster does not answer');
    expect(find('.load .why')).toBeNull();
    expect(find('.problems li')).not.toBeNull();
    expect(chart()).toBeDefined();
  });

  it('tells a missing right from a failed read', async () => {
    const denied = await render(DENIED);
    expect(denied.find('.nodes button.change-access')).not.toBeNull();
    expect(denied.find('.load button.change-access')).not.toBeNull();
    expect(denied.chart()).toBeUndefined();
    TestBed.resetTestingModule();

    const unread = await render({ ...FULL, events: [], unread: ['events'], account: null });
    expect(unread.text('.events .why')).toBe('Could not be read just now');
    expect(unread.find('.events button.change-access')).toBeNull();
    expect(unread.text('.may .unread')).toBe('The rights could not be read');
  });

  it('explains instead of a chart without metrics-server', async () => {
    const { text, chart, element } = await render(NO_METRICS);

    expect(text('.load .absent')).toContain('metrics-server');
    expect(chart()).toBeUndefined();
    expect(element.querySelector('[data-meter]')).toBeNull();
  });

  it('never draws a missing measurement as zero', () => {
    const at = (hour: number) => `2026-12-25T0${hour}:00:00Z`;
    const found = measured([
      { at: at(1), cpu: 0.5, memory: 0.6 },
      { at: at(2) },
      { at: at(3), cpu: null, memory: 0.7 },
      { at: at(4), cpu: 0.4, memory: 0.8 },
    ]);

    expect(found.times).toEqual([at(1), at(4)]);
    expect(found.series).toEqual([
      { line: 'cpu', values: [50, 40] },
      { line: 'memory', values: [60, 80] },
    ]);
  });

  const drawnAt = (at: string) => TestBed.inject(KeelDates).format(at, { ...DATE, ...TIME });

  const without = (...empty: number[]) =>
    LOAD.points
      .slice(0, 5)
      .map((point, index) => (empty.includes(index) ? { at: point.at } : point));

  it('says that readings are missing inside the period and ends the axis at drawn ones', async () => {
    const points = without(2, 4);
    const { text, find, chart } = await render(FULL, {
      answers: { [CLUSTER_LOAD]: ok({ ...LOAD, points }) },
    });

    expect(text('.load .gaps')).toBe('Part of this period has no readings');
    expect(find('.load .since')).toBeNull();
    expect(chart()?.axisLabels()).toBe('ends');
    expect(chart()?.labels()[0]).toBe(drawnAt(points[0].at));
    expect(chart()?.labels().at(-1)).toBe(drawnAt(points[3].at));
  });

  it('says since when there are readings if the history starts inside the period', async () => {
    const points = without(0, 1);
    const { text, find, chart } = await render(FULL, {
      answers: { [CLUSTER_LOAD]: ok({ ...LOAD, points }) },
    });

    expect(text('.load .since')).toBe(`Readings since ${drawnAt(points[2].at)}`);
    expect(find('.load .gaps')).toBeNull();
    expect(chart()?.labels()[0]).toBe(drawnAt(points[2].at));
  });

  it('dots a single reading only and reads every line out', async () => {
    const many = await render(FULL);
    expect(many.chart()?.points()).toBe(false);
    TestBed.resetTestingModule();

    const { chart, element } = await render(FULL, {
      answers: { [CLUSTER_LOAD]: ok({ ...LOAD, points: LOAD.points.slice(0, 1) }) },
    });

    expect(chart()?.points()).toBe(true);
    expect(element.querySelectorAll('.load phx-chart ul li')).toHaveLength(2);
  });

  it('asks for the chosen period and drops a late answer', async () => {
    const { fixture, client, find, chart } = await render(FULL);
    const held: Subject<Envelope>[] = [];
    const call = client.call.bind(client);
    jest.spyOn(client, 'call').mockImplementation(<T>(func: string, params?: unknown) => {
      if (func !== CLUSTER_LOAD) {
        return call<T>(func, params);
      }
      client.calls.push({ func, params, options: {} });
      const answer = new Subject<Envelope>();
      held.push(answer);
      return answer as unknown as Observable<Envelope<T>>;
    });

    find<HTMLButtonElement>('[data-period="week"]')?.click();
    find<HTMLButtonElement>('[data-period="month"]')?.click();
    held[1].next(ok({ ...LOAD, points: LOAD.points.slice(0, 2) }));
    held[0].next(ok(LOAD));
    await settle(fixture);

    expect(client.callsOf(CLUSTER_LOAD).map((entry) => entry.params)).toEqual([
      { cluster: 'kc_1', period: 'day' },
      { cluster: 'kc_1', period: 'week' },
      { cluster: 'kc_1', period: 'month' },
    ]);
    expect(chart()?.labels()).toHaveLength(2);
  });

  const fakeTicks = () => jest.useFakeTimers({ doNotFake: ['setTimeout', 'clearTimeout'] });

  it('reads the load again every 5 minutes, and every minute for an hour', async () => {
    fakeTicks();
    const { fixture, client, find, chart } = await render(FULL);
    const reads = () => client.callsOf(CLUSTER_LOAD).length;

    jest.advanceTimersByTime(LOAD_EVERY_MS.day - 1);
    expect(reads()).toBe(1);
    jest.advanceTimersByTime(1);
    expect(reads()).toBe(2);

    find<HTMLButtonElement>('[data-period="hour"]')?.click();
    await settle(fixture);
    jest.advanceTimersByTime(LOAD_EVERY_MS.hour);
    expect(reads()).toBe(4);

    const held = jest.spyOn(client, 'call').mockReturnValue(new Subject<Envelope<never>>());
    jest.advanceTimersByTime(LOAD_EVERY_MS.hour);
    expect(held).toHaveBeenCalledWith(CLUSTER_LOAD, { cluster: 'kc_1', period: 'hour' });
    fixture.detectChanges();
    expect(chart()).toBeDefined();
    expect(find('.load phx-loader')).toBeNull();
  });

  it('does not read the load in a hidden tab and reads it once the tab is seen', async () => {
    fakeTicks();
    const seen = jest.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
    const { client } = await render(FULL);
    const reads = () => client.callsOf(CLUSTER_LOAD).length;

    jest.advanceTimersByTime(3 * LOAD_EVERY_MS.day);
    document.dispatchEvent(new Event('visibilitychange'));
    expect(reads()).toBe(1);

    seen.mockReturnValue('visible');
    document.dispatchEvent(new Event('visibilitychange'));
    document.dispatchEvent(new Event('visibilitychange'));
    expect(reads()).toBe(2);
  });

  it('draws nothing and claims no gap while no readings have come', async () => {
    const { text, find, chart } = await render(FULL, {
      answers: { [CLUSTER_LOAD]: ok(EMPTY_LOAD) },
    });

    expect(measured(EMPTY_LOAD.points).gaps).toBe(false);
    expect(chart()).toBeUndefined();
    expect(find('.load .gaps')).toBeNull();
    expect(text('.load .empty')).toBeTruthy();
  });

  it('reads again on a live event and keeps the period', async () => {
    const { fixture, client, events, find } = await render(FULL);
    find<HTMLButtonElement>('[data-period="hour"]')?.click();

    events.next({ type: 'kube.cluster.polled' } as KeelEvent);
    await new Promise((done) => setTimeout(done, 300));
    await settle(fixture);

    expect(client.callsOf(CLUSTER_OVERVIEW)).toHaveLength(2);
    expect(client.callsOf(CLUSTER_LOAD).at(-1)?.params).toEqual({
      cluster: 'kc_1',
      period: 'hour',
    });
  });

  it('disconnects only with the name typed and confirmed', async () => {
    const { client, screen, component } = await render(FULL, {
      answers: { [CLUSTER_DELETE]: ok({}) },
    });
    const asked: PhxConfirmOptions[] = [];
    const answers = [false, true];
    jest.spyOn(TestBed.inject(PhxConfirmService), 'open').mockImplementation((options) => {
      asked.push(options as PhxConfirmOptions);
      const confirmed = answers.shift() === true;
      return { afterClosed: Promise.resolve({ confirmed }) } as unknown as PhxConfirmRef;
    });

    await component.disconnect();
    expect(client.callsOf(CLUSTER_DELETE)).toHaveLength(0);

    await component.disconnect();
    expect(asked[0].input?.expected).toBe('production');
    expect(client.callsOf(CLUSTER_DELETE).map((entry) => entry.params)).toEqual([{ id: 'kc_1' }]);
    expect(screen).toHaveBeenCalledWith({ screen: 'kube.cluster.list', params: {} });
  });

  it('checks again and shows a refusal', async () => {
    const { fixture, client, find, component } = await render(FULL, {
      answers: {
        [CLUSTER_RECHECK]: {
          ok: false,
          error: { code: 'unavailable', key: 'kube.cluster.error.timeout' },
        },
      },
    });

    await component.recheck();
    await settle(fixture);

    expect(client.callsOf(CLUSTER_RECHECK)[0].params).toEqual({ id: 'kc_1' });
    expect(client.callsOf(CLUSTER_OVERVIEW)).toHaveLength(2);
    expect(find('.failed')?.textContent).toContain('The cluster did not answer in time');
  });

  it('offers a retry when the page cannot be read', async () => {
    const { fixture, find, text } = await render(FULL, {
      answers: {
        [CLUSTER_OVERVIEW]: [
          { ok: false, error: { code: 'unavailable', key: 'kube.cluster.error.timeout' } },
          ok(FULL),
        ],
      },
    });

    find<HTMLButtonElement>('phx-error button')?.click();
    await settle(fixture);

    expect(text('.ready')).toBe('2 problems');
  });

  const listed = (account: AccountView) =>
    accessRows(account, 'en', (key) => key).map((row) => `${row.id}:${row.state}`);

  it.each(RIGHTS)('lists the rights of %s in %j', (access, namespaces, secrets, expected) => {
    const granted = { see: true, change: access !== 'view', secrets };

    const account = { own: true, access, namespaces, secrets, terminal: false, granted };

    expect(listed(account)).toEqual(expected);
  });

  it.each(LEFT)(
    'tells of the rights left beyond %s in %j by %j',
    (access, namespaces, left, expected) => {
      const granted = { see: true, secrets: false, terminal: false, ...left };

      const account = { own: true, access, namespaces, secrets: false, terminal: false, granted };

      expect(listed(account)).toEqual(expected);
    },
  );

  it.each(STATES)(
    'tells chosen %s with granted %s of own account %s as %s',
    (chosen, granted, own, expected) => {
      expect(accessState(chosen, granted, own)).toBe(expected);
    },
  );

  it('claims no right of a server that does not tell what is granted', () => {
    const account: AccountView = {
      own: true,
      access: 'work',
      namespaces: [],
      secrets: true,
      terminal: true,
    };

    expect(listed(account)).toEqual([
      'see:unchecked',
      'change:unchecked',
      'secrets:unchecked',
      'terminal:unchecked',
    ]);
  });

  it('waits for a chosen terminal the cluster has not granted yet', () => {
    const granted = { see: true, change: true, secrets: false, terminal: false };
    const account: AccountView = {
      own: true,
      access: 'work',
      namespaces: [],
      secrets: false,
      terminal: true,
      granted,
    };

    expect(listed(account)).toContain('terminal:waiting');
  });

  it('does not warn of Secrets or a terminal that the full level opens anyway', () => {
    const granted = { see: true, change: true, secrets: true, terminal: true };
    const account: AccountView = {
      own: true,
      access: 'full',
      namespaces: [],
      secrets: false,
      terminal: false,
      granted,
    };

    expect(listed(account)).toEqual(['see:yes', 'change:yes', 'secrets:no', 'terminal:no']);
  });

  it('leads to the rights screen while the cluster lags and reads the card again', async () => {
    const { fixture, find, text, screen, component } = await render(WAITING, {
      answers: {
        [CLUSTER_OVERVIEW]: [ok(WAITING), ok(FULL)],
        [CLUSTER_RECHECK]: ok({}),
      },
    });

    expect(text('.may [data-row="change"]')).toContain('Waiting to be applied in the cluster');
    find<HTMLButtonElement>('.may button.update-rights')?.click();
    expect(screen).toHaveBeenCalledWith({ screen: CLUSTER_RIGHTS, params: { cluster: 'kc_1' } });

    await component.recheck();
    await settle(fixture);

    expect(text('.may [data-row="change"]')).toContain('Yes');
    expect(find('.may .outdated')).toBeNull();
  });

  it('offers no update of the rights of a kubeconfig account or of an unchecked one', async () => {
    const file = await render(REFUSED_FILE);
    expect(file.text('.may [data-row="change"]')).toContain('The cluster does not allow it');
    expect(file.find('.may .outdated')).toBeNull();
    TestBed.resetTestingModule();

    const unchecked = await render(UNCHECKED);
    expect(unchecked.text('.may [data-row="change"]')).toContain('Chosen, not checked');
    expect(unchecked.find('.may .outdated')).toBeNull();
  });
});
