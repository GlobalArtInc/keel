import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { CdkDropList, type CdkDragDrop } from '@angular/cdk/drag-drop';
import { TestBed } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelCallError, KeelClient, PROBLEM_LIST, type Problem } from '@globalart/keel/client';
import type {
  Boot,
  BootShortcut,
  BootWidget,
  Descriptor,
  Envelope,
  HomeBody,
  HomeLine,
  HomeOfferItem,
  HomePayload,
  HomeQuery,
  HomeRange,
  HomeState,
  Messages,
} from '@globalart/keel/meta';
import { KeelListComponent } from '@globalart/keel/renderer';
import { hasDashboard, keelProviders } from '@globalart/keel/shell';
import {
  KEEL_BOOT,
  KeelMockClient,
  errorEnvelope,
  okEnvelope,
  pageEnvelope,
  type CannedAnswer,
  type CannedHome,
} from '@globalart/keel/testing';
import { CHART_RANGES, isFractionLabel, thinned } from './home/chart';
import { startRefresh } from './home/refresh';
import { PhxToastService, PhxWidgetGridComponent } from '@globalart/phoenix-ui';
import { Subject, of, throwError } from 'rxjs';

const DUMP = resolve(__dirname, '../../../../../contracts/dump/admin/functions');
const ACCOUNT = '01J8A0000000000000000000A2';
const ZONES_WIDGET = 'dns.widget.zones';
const ACCOUNTS_WIDGET = 'keel.widget.accounts';
const PREF_SET = 'settings.pref.set';
const STATS_SERIES = 'stats.series';
const ABOUT = 'demo.about';
const NOTES = 'demo.notes';
const NEW_SITE = 'demo.site.create';
const TASK_LIST = 'task.list';
const NOTE_LIST = 'note.list';
const OFFER = 'hosting.app.offer';
const CATALOG = 'hosting.app.catalog';
const WATCHED_BY_THE_RAIL = {
  [PROBLEM_LIST]: pageEnvelope([]),
  [TASK_LIST]: pageEnvelope([]),
};

const EN: Messages = {
  menu: { system: 'System', demo: 'Demo' },
  product: { demo: { brand: 'Keel Demo' } },
  keel: {
    brand: 'Keel',
    level: { admin: 'Administrator' },
    error: {
      unavailable: 'Temporarily unavailable',
      function_not_found: 'No such function',
      request: '{message} (request {id})',
    },
    shell: {
      rail: { notifications: 'Notifications', tasks: 'Tasks', help: 'Help' },
      home: {
        title: 'Home',
        settings: 'Home settings',
        open: 'Open {title}',
        restore: 'Show all hidden cards',
        hide: 'Hide',
        empty: 'Every card is hidden',
        tiles_empty: 'Every tile is hidden',
        tiles: 'Tiles',
        cards: 'Cards',
        drag: 'Drag to reorder',
        sparkline: 'Last 7 days',
        range_label: 'Period',
        chart_empty: 'No data for this period',
        chart_legend: 'Series',
        chart_summary: '{label}: {last} now, from {min} to {max}',
        range: { today: 'Today', week: 'Week', month: '30 days' },
        refresh: {
          title: 'Refresh',
          off: 'Do not refresh',
          every: 'Every {seconds} seconds',
          s10: 'Every 10 seconds',
          s30: 'Every 30 seconds',
          s60: 'Every minute',
          s300: 'Every 5 minutes',
          s900: 'Every 15 minutes',
          s3600: 'Every hour',
        },
        unit: { count: 'Total' },
      },
      user: { language: 'Language', theme: 'Theme' },
    },
  },
  dns: { widget: { zones: { title: 'Zones' } } },
  hosting: { app: { offer: { title: 'Install your first application' } } },
  notify: {
    problem: {
      list: { title: 'Problems' },
      empty: 'No problem is open',
      column: { key: 'Problem', severity: 'Severity', subject: 'Subject', count: 'Seen' },
      severity: { warning: 'Warning', critical: 'Critical' },
      open: { true: 'Open', false: 'Cleared' },
    },
  },
};

const BROKEN: HomeState = {
  phase: 'failed',
  error: { code: 'internal', key: 'keel.error.internal' },
};
const LATE: HomeState = { phase: 'late' };

type Served = Record<string, HomeState | HomeState[]>;

interface Waiting {
  query: HomeQuery;
  answer: Subject<HomePayload>;
  release(): void;
}

interface Gate {
  home: CannedHome;
  waiting: Waiting[];
  held: (query: HomeQuery) => boolean;
}

interface Scene {
  states?: Served;
  badges?: Record<string, string>;
  answers?: Record<string, CannedAnswer>;
  home?: CannedHome;
}

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(DUMP, name), 'utf8')) as T;
}

function descriptor(func: string): Descriptor {
  return load<Descriptor>(`${func}.json`);
}

function withWidgets(boot: Boot, dashboard: BootWidget[], shortcuts: BootShortcut[] = []): Boot {
  return { ...boot, dashboard, shortcuts };
}

function aboutDescriptor(): Descriptor {
  const base = descriptor(STATS_SERIES);
  return {
    ...base,
    name: ABOUT,
    module: 'demo',
    kind: 'get',
    result: {
      type: 'object',
      properties: { version: { type: 'string' }, channel: { type: 'string' } },
    },
    ui: {
      title: 'demo.about.title',
      actions: [{ id: 'check', role: 'button', function: 'demo.about.check' }],
    },
  } as Descriptor;
}

function notesDescriptor(): Descriptor {
  return {
    ...aboutDescriptor(),
    name: NOTES,
    ui: { title: 'demo.notes.title' },
    result: {
      type: 'object',
      properties: { notes: { type: 'array', items: { type: 'string' } } },
    },
  } as Descriptor;
}

function ready(body: HomeBody): HomeState {
  return { phase: 'ready', body };
}

function propsOf(data: unknown): HomeState {
  return ready({ kind: 'props', data });
}

const VERSION = propsOf({ version: '0.6.0', channel: 'stable' });

function statOf(value: number, points: number[] = [], note?: string): HomeState {
  return ready({ kind: 'stat', stat: { value, unit: 'count', note }, points });
}

function listOf(data: unknown[], labels: Record<string, string> = {}): HomeState {
  const choices = Object.entries(labels).map(([value, label]) => ({ value, label }));
  return ready({
    kind: 'list',
    page: { data, total: data.length },
    labels: choices.length === 0 ? {} : { 'keel.account.options': choices },
  });
}

function lineOf(key: string, label: string, values: number[]): HomeLine {
  return {
    key,
    label,
    unit: 'percent',
    points: values.map((value, minute) => ({
      at: new Date(Date.UTC(2026, 11, 24, 10, minute)).toISOString(),
      value,
    })),
  };
}

function chartOf(range: HomeRange, lines: HomeLine[]): HomeState {
  return ready({ kind: 'chart', range, lines });
}

const OFFER_WIDGET: BootWidget = {
  kind: 'offer',
  func: OFFER,
  title: 'hosting.app.offer.title',
  screen: CATALOG,
};

function offerDescriptor(): Descriptor {
  return { ...aboutDescriptor(), name: OFFER, ui: undefined } as Descriptor;
}

function offerItem(id: string, over: Partial<HomeOfferItem> = {}): HomeOfferItem {
  return {
    id,
    name: id,
    note: `about ${id}`,
    icon: 'cloud',
    hue: 200,
    action: 'Install',
    screen: 'hosting.app.install',
    params: { app: id },
    main: false,
    disabled: false,
    ...over,
  };
}

function offerOf(items: HomeOfferItem[]): HomeState {
  return ready({
    kind: 'offer',
    offer: { text: 'Name a domain', items, more: 'All applications' },
  });
}

function served(
  boot: Boot,
  descriptors: Descriptor[],
  states: Served,
  badges: Record<string, string> = {},
): CannedHome {
  const queues = new Map(Object.entries(states).map(([func, state]) => [func, [state].flat()]));
  const titleOf = (func: string): string =>
    descriptors.find((entry) => entry.name === func)?.ui?.title ?? func;
  const next = (func: string): HomeState => {
    const queue = queues.get(func) ?? [];
    const state = queue.length > 1 ? queue.shift() : queue[0];
    if (state === undefined) {
      throw new Error(`no state for ${func}`);
    }
    return state;
  };
  return (query) => {
    const asked = (name: string): boolean => !query.only || query.only.includes(name);
    const widgets = (boot.dashboard ?? []).filter((widget) => asked(widget.func));
    return of({
      cards: widgets.map((widget) => ({
        func: widget.func,
        title: widget.title ?? titleOf(widget.func),
        target: titleOf(widget.screen ?? widget.func),
        state:
          widget.hidden === true && !query.only
            ? ({ phase: 'hidden' } as HomeState)
            : next(widget.func),
      })),
      badges: Object.fromEntries(Object.entries(badges).filter(([screen]) => asked(screen))),
      descriptors:
        query.descriptors === false
          ? []
          : descriptors.filter((entry) => widgets.some((widget) => widget.func === entry.name)),
    });
  };
}

function gate(answers: CannedHome, held: (query: HomeQuery) => boolean): Gate {
  const state: Gate = {
    waiting: [],
    held,
    home: (query) => {
      if (!state.held(query)) {
        return answers(query);
      }
      const answer = new Subject<HomePayload>();
      state.waiting.push({ query, answer, release: () => answers(query).subscribe(answer) });
      return answer;
    },
  };
  return state;
}

function client(boot: Boot, descriptors: Descriptor[], scene: Scene = {}): KeelMockClient {
  return new KeelMockClient({
    boot,
    descriptors,
    catalogue: { lang: 'en', messages: EN },
    answers: { ...WATCHED_BY_THE_RAIL, ...scene.answers },
    home: scene.home ?? served(boot, descriptors, scene.states ?? {}, scene.badges),
  });
}

function cardFuncs(element: HTMLElement): (string | null)[] {
  return [...element.querySelectorAll('phx-widget-card')].map((card) =>
    card.getAttribute('data-widget-func'),
  );
}

function card(element: HTMLElement, func: string): HTMLElement | null {
  return element.querySelector(`phx-widget-card[data-widget-func="${func}"]`);
}

function statValue(element: HTMLElement): string | undefined {
  return element.querySelector('keel-home-stat [data-stat-value]')?.textContent?.trim();
}

function ranges(element: HTMLElement): (string | null)[] {
  return [...element.querySelectorAll('[role="radio"]')].map((pill) =>
    pill.getAttribute('aria-checked'),
  );
}

function pickRange(element: HTMLElement, range: HomeRange): void {
  const pills = element.querySelectorAll<HTMLButtonElement>('[role="radio"]');
  pills[CHART_RANGES.indexOf(range)]?.click();
}

function overlay(selector: string): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(`.cdk-overlay-container ${selector}`)];
}

async function settle(harness: RouterTestingHarness): Promise<void> {
  await harness.fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  harness.detectChanges();
}

async function choose(harness: RouterTestingHarness, selector: string): Promise<void> {
  html(harness).querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
  await settle(harness);
  overlay(selector)[0]?.click();
  await settle(harness);
}

function problem(key: string, count: number): Problem {
  return {
    id: `01J9Q3W6B1R8N5X2K4T7M0V9P${count}`,
    key,
    subject: ACCOUNT,
    severity: 'warning',
    params: { count },
    accountId: ACCOUNT,
    source: 'poll',
    count,
    open: true,
    raisedAt: '2026-09-20T09:00:00Z',
    updatedAt: '2026-09-20T09:00:00Z',
  };
}

async function render(boot: Boot, mock: KeelMockClient): Promise<RouterTestingHarness> {
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: mock }],
  });
  const harness = await RouterTestingHarness.create();
  await harness.navigateByUrl('/');
  await settle(harness);
  await settle(harness);
  return harness;
}

function html(harness: RouterTestingHarness): HTMLElement {
  return harness.fixture.nativeElement;
}

function fakeClock(): void {
  jest.useFakeTimers({
    doNotFake: [
      'Date',
      'hrtime',
      'nextTick',
      'performance',
      'queueMicrotask',
      'requestAnimationFrame',
      'cancelAnimationFrame',
      'requestIdleCallback',
      'cancelIdleCallback',
      'setImmediate',
      'clearImmediate',
      'setTimeout',
      'clearTimeout',
    ],
  });
}

const PREF_SAVED = { [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }) };

function only(...names: string[]): HomeQuery {
  return { only: names, descriptors: false, wait: true };
}

describe('the home dashboard', () => {
  afterEach(() => {
    jest.useRealTimers();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('the page asks /home once and sends nothing else for any of its cards', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'stat', func: ZONES_WIDGET },
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: NOTE_LIST, limit: 5 },
      { kind: 'chart', func: STATS_SERIES, query: { series: [{ key: 'a', label: 'demo.cpu' }] } },
    ]);
    const mock = client(
      boot,
      [
        descriptor(ZONES_WIDGET),
        aboutDescriptor(),
        descriptor(NOTE_LIST),
        descriptor(STATS_SERIES),
      ],
      {
        states: {
          [ZONES_WIDGET]: statOf(3),
          [ABOUT]: VERSION,
          [NOTE_LIST]: listOf([{ id: 'n1', title: 'Renew', accountId: ACCOUNT }], {
            [ACCOUNT]: 'Acme Ltd',
          }),
          [STATS_SERIES]: chartOf('today', [lineOf('a', 'demo.cpu', [1, 2])]),
        },
      },
    );
    const described = jest.spyOn(mock, 'descriptor');
    const element = html(await render(boot, mock));
    expect(statValue(element)).toBe('3');
    expect(element.querySelectorAll('phx-widget-card phx-skeleton')).toHaveLength(0);
    expect(element.querySelectorAll('phx-prop')).toHaveLength(2);
    expect(element.querySelectorAll('keel-compact-table tbody tr')).toHaveLength(1);
    expect(element.querySelector('phx-chart ul li')).not.toBeNull();
    expect(element.textContent).toContain('Acme Ltd');
    expect(mock.homes).toEqual([{}]);
    expect(element.querySelector('phx-sparkline')).toBeNull();
    expect(mock.calls).toEqual([]);
    const cards = [ZONES_WIDGET, ABOUT, NOTE_LIST, STATS_SERIES];
    expect(described.mock.calls.filter(([func]) => cards.includes(func))).toEqual([]);
  });

  it('a list widget renders one card with its rows, their labels and a link to the screen', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'list', func: PROBLEM_LIST, title: 'demo.signins', limit: 5 },
    ]);
    expect(hasDashboard(boot)).toBe(true);
    const rows = [1, 2, 3, 4, 5].map((count) => problem(`demo.problem.${count}`, count));
    const mock = client(boot, [descriptor(PROBLEM_LIST)], {
      states: { [PROBLEM_LIST]: listOf(rows, { [ACCOUNT]: 'Acme Ltd' }) },
      answers: {
        [PROBLEM_LIST]: pageEnvelope(rows),
        'keel.account.options': okEnvelope({ data: [], more: false }),
      },
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(TestBed.inject(Router).url).toBe('/');
    const cards = element.querySelectorAll('phx-widget-card');
    expect(cards).toHaveLength(1);
    expect(cards[0].getAttribute('data-widget-kind')).toBe('list');
    expect(cards[0].querySelector('.title__text')?.textContent?.trim()).toBe('demo.signins');
    const link = cards[0].querySelector<HTMLAnchorElement>('a.open');
    expect(link?.getAttribute('href')).toBe(`/f/${PROBLEM_LIST}`);
    expect(link?.textContent?.trim()).toBe('Open Problems');
    const list = cards[0].querySelector('keel-list');
    expect(list?.getAttribute('data-compact')).toBe('5');
    expect(list?.querySelectorAll('keel-compact-table tbody tr')).toHaveLength(5);
    expect(list?.textContent).toContain('Acme Ltd');

    link?.click();
    await harness.fixture.whenStable();
    expect(TestBed.inject(Router).url).toBe(`/f/${PROBLEM_LIST}`);
  });

  it('a boot without widgets and without tiles redirects to the first menu item', async () => {
    const boot = withWidgets(KEEL_BOOT.none, []);
    expect(hasDashboard(boot)).toBe(false);
    const mock = client(boot, []);
    const harness = await render(boot, mock);
    expect(TestBed.inject(Router).url).toBe(`/f/${boot.menu[0].items[0].func}`);
    expect(html(harness).querySelector('keel-home')).toBeNull();
    expect(mock.homes).toEqual([]);
  });

  it('a stat widget is a tile with its number, its note and a sparkline of its points', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }]);
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      states: { [ZONES_WIDGET]: statOf(1234, [9, 10, 12], 'received from other servers: 3') },
    });
    const element = html(await render(boot, mock));
    const tile = element.querySelector(`keel-home-stat[data-widget-func="${ZONES_WIDGET}"]`);
    expect(tile?.getAttribute('data-widget-kind')).toBe('stat');
    expect(statValue(element)).toBe('1,234');
    expect(tile?.querySelector('.label')?.textContent?.trim()).toBe('Zones');
    expect(tile?.querySelector('[data-stat-note]')?.textContent?.trim()).toBe(
      'received from other servers: 3',
    );
    expect(element.querySelector('phx-widget-card')).toBeNull();
    const sparkline = tile?.querySelector('phx-sparkline');
    expect(sparkline?.getAttribute('data-points')).toBe('3');
    expect(sparkline?.querySelector('svg')?.getAttribute('aria-label')).toBe('Last 7 days');
  });

  it('a props widget shows the rows of its object and its action button runs the function and asks for the card again', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const mock = client(boot, [aboutDescriptor()], {
      states: { [ABOUT]: VERSION },
      answers: { 'demo.about.check': okEnvelope({}) },
    });
    const harness = await render(boot, mock);
    const about = card(html(harness), ABOUT);
    expect(about?.getAttribute('data-widget-kind')).toBe('props');
    const values = [...(about?.querySelectorAll('phx-prop .value-text') ?? [])].map((cell) =>
      cell.textContent?.trim(),
    );
    expect(values).toEqual(['0.6.0', 'stable']);
    expect(about?.querySelector('a.open')?.getAttribute('href')).toBe(`/f/${ABOUT}`);
    about?.querySelector<HTMLButtonElement>('button[data-action="check"]')?.click();
    await settle(harness);
    expect(mock.calls.map((call) => call.func)).toEqual(['demo.about.check']);
    expect(mock.homes).toEqual([{}, only(ABOUT)]);
  });

  it('a list card that says its rows are stale asks for that card alone', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5 },
    ]);
    const mock = client(boot, [aboutDescriptor(), descriptor(PROBLEM_LIST)], {
      states: {
        [ABOUT]: VERSION,
        [PROBLEM_LIST]: [listOf([]), listOf([problem('demo.problem.1', 1)])],
      },
    });
    const harness = await render(boot, mock);
    harness.fixture.debugElement
      .query(By.directive(KeelListComponent))
      .injector.get(KeelListComponent)
      .compactStale.emit();
    await settle(harness);
    expect(mock.homes).toEqual([{}, only(PROBLEM_LIST)]);
    expect(html(harness).querySelectorAll('keel-compact-table tbody tr')).toHaveLength(1);
  });

  it('a card whose widget names another screen links to that screen and says its title', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT, screen: PROBLEM_LIST }]);
    const mock = client(boot, [aboutDescriptor(), descriptor(PROBLEM_LIST)], {
      states: { [ABOUT]: VERSION },
    });
    const element = html(await render(boot, mock));
    const link = element.querySelector<HTMLAnchorElement>(`phx-widget-card a.open`);
    expect(link?.getAttribute('href')).toBe(`/f/${PROBLEM_LIST}`);
    expect(link?.textContent?.trim()).toBe('Open Problems');
  });

  it('a props value shows a fill bar from its share field and a badge in the tone of its tone field, and the two fields stay out of the rows', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const described = {
      ...aboutDescriptor(),
      ui: { title: 'demo.about.title' },
      result: {
        type: 'object',
        properties: {
          memory: { type: 'string', 'x-ui': { meter: 'memory_share' } },
          memory_share: { type: 'number' },
          available: { type: 'string', 'x-ui': { badge: 'tone' } },
          tone: { type: 'string' },
        },
      },
    } as Descriptor;
    const mock = client(boot, [described], {
      states: {
        [ABOUT]: propsOf({
          memory: '457 MiB of 8.0 GiB',
          memory_share: 0.06,
          available: '0.6.1',
          tone: 'warning',
        }),
      },
    });
    const about = card(html(await render(boot, mock)), ABOUT);
    expect(about?.querySelectorAll('phx-prop')).toHaveLength(2);
    expect(about?.querySelector('phx-progress-bar')).not.toBeNull();
    const badge = about?.querySelector('.badge');
    expect(badge?.textContent?.trim()).toBe('0.6.1');
    expect(badge?.getAttribute('data-tone')).toBe('warning');
  });

  function notesBoot(stacked = false): [Boot, Descriptor[]] {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT, ...(stacked ? { stacked } : {}) },
      { kind: 'props', func: NOTES },
    ]);
    return [boot, [aboutDescriptor(), notesDescriptor()]];
  }

  it('a props value that is a list of lines shows as bullets', async () => {
    const [boot, descriptors] = notesBoot();
    const mock = client(boot, descriptors, {
      states: { [ABOUT]: VERSION, [NOTES]: propsOf({ notes: ['Added things', 'Fixed it'] }) },
    });
    const element = html(await render(boot, mock));
    const notes = card(element, NOTES);
    const lines = [...(notes?.querySelectorAll('li') ?? [])];
    expect(lines.map((line) => line.textContent?.trim())).toEqual(['Added things', 'Fixed it']);
    expect(notes?.querySelector('phx-prop')).toBeNull();
    expect(notes?.querySelector('ul.lone')).not.toBeNull();
    expect(card(element, ABOUT)?.querySelector('ul.lone')).toBeNull();
  });

  it('a stacked props card puts the label of every value above it', async () => {
    const [boot, descriptors] = notesBoot(true);
    const mock = client(boot, descriptors, {
      states: { [ABOUT]: VERSION, [NOTES]: propsOf({ notes: ['Added things'] }) },
    });
    const element = html(await render(boot, mock));
    expect(card(element, ABOUT)?.querySelectorAll('phx-prop.stacked')).toHaveLength(2);
    expect(card(element, NOTES)?.querySelectorAll('phx-prop.stacked')).toHaveLength(0);
  });

  it('a list card shows only its named columns in that order and the one row action as a button', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      {
        kind: 'list',
        func: TASK_LIST,
        limit: 5,
        columns: ['state', 'function'],
        row_action: 'open',
      },
    ]);
    const rows = [
      { id: 'T1', function: 'demo.run', state: 'done', createdAt: '2026-12-24T10:00:00Z' },
      { id: 'T2', function: 'demo.stop', state: 'failed', createdAt: '2026-12-24T11:00:00Z' },
    ];
    const mock = client(boot, [descriptor(TASK_LIST)], {
      states: { [TASK_LIST]: listOf(rows) },
    });
    const element = html(await render(boot, mock));
    const list = element.querySelector('keel-list');
    const heads = [...(list?.querySelectorAll('thead th') ?? [])].map((cell) =>
      cell.textContent?.trim(),
    );
    expect(heads.filter((text) => text !== '' && text !== undefined)).toEqual([
      'task.column.state',
      'task.column.function',
      list?.querySelector('button[data-action="open"]')?.textContent?.trim(),
    ]);
    expect(list?.querySelectorAll('button[data-action="open"]')).toHaveLength(2);
    expect(list?.querySelector('tbody .expand, [aria-expanded], .kebab')).toBeNull();
    expect(list?.querySelector('[data-column="createdAt"]')).toBeNull();
  });

  it('a headerless list whose first column is a status draws it as a dot without its word', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      {
        kind: 'list',
        func: PROBLEM_LIST,
        limit: 5,
        headerless: true,
        columns: ['severity', 'key'],
      },
    ]);
    const mock = client(boot, [descriptor(PROBLEM_LIST)], {
      states: { [PROBLEM_LIST]: listOf([problem('demo.problem.1', 1)]) },
    });
    const list = html(await render(boot, mock)).querySelector('keel-list');
    const dot = list?.querySelector('.mark[data-status="warning"]');
    expect(dot).not.toBeNull();
    expect(dot?.parentElement?.textContent?.trim()).toBe('');
    expect(dot?.getAttribute('aria-label')).toBe('Warning');
    expect(list?.textContent).toContain('demo.problem.1');
    expect(list?.textContent).not.toContain('Warning');
  });

  it('a props card whose every value is empty is not drawn', async () => {
    const [boot, descriptors] = notesBoot();
    const mock = client(boot, descriptors, {
      states: { [ABOUT]: VERSION, [NOTES]: propsOf({ notes: [] }) },
    });
    expect(cardFuncs(html(await render(boot, mock)))).toEqual([ABOUT]);
  });

  it('a tile shows the badge of its screen, and a screen without one in the answer shows none', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe', badge: 'demo.badge' },
      {
        screen: 'demo.user.create',
        label: 'demo.new_user',
        icon: 'user-plus',
        badge: 'demo.empty',
      },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [], tiles);
    const mock = client(boot, [], { badges: { [NEW_SITE]: '0.6.1 available' } });
    const element = html(await render(boot, mock));
    const badges = [...element.querySelectorAll('keel-home-tiles a.tile')].map(
      (tile) => tile.querySelector('[data-tile-badge]')?.textContent?.trim() ?? null,
    );
    expect(badges).toEqual(['0.6.1 available', null]);
    expect(mock.homes).toEqual([{}]);
    expect(mock.calls).toEqual([]);
  });

  it('a chart widget plots its lines and another range is asked for that card alone', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      {
        kind: 'chart',
        func: STATS_SERIES,
        title: 'demo.resources',
        query: {
          series: [
            { key: 'host.cpu.busy', label: 'demo.cpu' },
            { key: 'host.memory.used', label: 'demo.memory' },
          ],
        },
      },
    ]);
    const lines = [
      lineOf('host.cpu.busy', 'demo.cpu', [1, 2, 3]),
      lineOf('host.memory.used', 'demo.memory', [10, 11, 12]),
    ];
    const mock = client(boot, [descriptor(STATS_SERIES)], {
      states: { [STATS_SERIES]: [chartOf('today', lines), chartOf('week', lines)] },
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const resources = card(element, STATS_SERIES);
    expect(resources?.getAttribute('data-widget-kind')).toBe('chart');
    expect(resources?.querySelector('.title__text')?.textContent?.trim()).toBe('demo.resources');
    const pills = [...(resources?.querySelectorAll('[role="radio"]') ?? [])];
    expect(pills.map((pill) => pill.textContent?.trim())).toEqual(['Today', 'Week', '30 days']);
    expect(ranges(element)).toEqual(['true', 'false', 'false']);
    const summary = [...(resources?.querySelectorAll('phx-chart ul li') ?? [])].map((line) =>
      line.textContent?.trim(),
    );
    expect(summary).toEqual([
      'demo.cpu: 3 % now, from 1 % to 3 %',
      'demo.memory: 12 % now, from 10 % to 12 %',
    ]);

    pickRange(element, 'week');
    await settle(harness);
    await settle(harness);
    expect(mock.homes[1]).toEqual({ ...only(STATS_SERIES), ranges: { [STATS_SERIES]: 'week' } });
    expect(ranges(element)).toEqual(['false', 'true', 'false']);
  });

  it('a chart without a single sample says there is no data for the period', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      {
        kind: 'chart',
        func: STATS_SERIES,
        query: { series: [{ key: 'host.cpu.busy', label: 'demo.cpu' }] },
      },
    ]);
    const mock = client(boot, [descriptor(STATS_SERIES)], {
      states: {
        [STATS_SERIES]: chartOf('today', [lineOf('host.cpu.busy', 'demo.cpu', [])]),
      },
    });
    const element = html(await render(boot, mock));
    expect(element.querySelector('phx-chart .empty')?.textContent?.trim()).toBe(
      'No data for this period',
    );
  });

  it('a newer range replaces the request of the older one, and leaving the page drops what is in flight', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'chart', func: STATS_SERIES, query: { series: [{ key: 'a', label: 'demo.cpu' }] } },
    ]);
    const lines = [lineOf('a', 'demo.cpu', [1, 2])];
    const gated = gate(
      served(boot, [descriptor(STATS_SERIES)], {
        [STATS_SERIES]: [chartOf('today', lines), chartOf('month', lines)],
      }),
      (query) => query.only !== undefined,
    );
    const mock = client(boot, [descriptor(STATS_SERIES)], { home: gated.home });
    const harness = await render(boot, mock);
    const element = html(harness);
    pickRange(element, 'week');
    await settle(harness);
    pickRange(element, 'month');
    await settle(harness);
    const [week, month] = gated.waiting;
    expect(week.answer.observed).toBe(false);
    expect(month.query.ranges).toEqual({ [STATS_SERIES]: 'month' });
    month.release();
    await settle(harness);
    week.answer.next({ cards: [], badges: {}, descriptors: [] });
    await settle(harness);
    expect(ranges(element)).toEqual(['false', 'false', 'true']);

    pickRange(element, 'today');
    await settle(harness);
    const last = gated.waiting[2];
    expect(last.answer.observed).toBe(true);
    harness.fixture.destroy();
    expect(last.answer.observed).toBe(false);
  });

  it('a late card keeps its skeleton and is asked for with only and wait', async () => {
    const [boot, descriptors] = notesBoot();
    const gated = gate(
      served(boot, descriptors, {
        [ABOUT]: VERSION,
        [NOTES]: [LATE, propsOf({ notes: ['Added things'] })],
      }),
      (query) => query.wait === true,
    );
    const mock = client(boot, descriptors, { home: gated.home });
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(card(element, ABOUT)?.querySelector('phx-prop')).not.toBeNull();
    expect(card(element, NOTES)?.querySelector('phx-skeleton')).not.toBeNull();
    expect(mock.homes).toEqual([{}, only(NOTES)]);

    gated.waiting[0].release();
    await settle(harness);
    expect(card(element, NOTES)?.querySelector('phx-skeleton')).toBeNull();
    expect(card(element, NOTES)?.querySelector('li')?.textContent?.trim()).toBe('Added things');
  });

  it('a card that is late again is not asked for a third time', async () => {
    const [boot, descriptors] = notesBoot();
    const mock = client(boot, descriptors, { states: { [ABOUT]: VERSION, [NOTES]: LATE } });
    const element = html(await render(boot, mock));
    expect(card(element, NOTES)?.querySelector('phx-skeleton')).not.toBeNull();
    expect(mock.homes).toEqual([{}, only(NOTES)]);
  });

  it('a failed card shows its error with a retry, leaves the others alone and is asked for alone', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'list', func: PROBLEM_LIST, limit: 5 },
      { kind: 'stat', func: ZONES_WIDGET },
    ]);
    const mock = client(boot, [descriptor(PROBLEM_LIST), descriptor(ZONES_WIDGET)], {
      states: {
        [PROBLEM_LIST]: [BROKEN, listOf([problem('demo.problem.1', 1)])],
        [ZONES_WIDGET]: statOf(3),
      },
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const problems = card(element, PROBLEM_LIST);
    expect(problems?.querySelector('phx-error')).not.toBeNull();
    expect(statValue(element)).toBe('3');
    problems?.querySelector<HTMLButtonElement>('phx-error button')?.click();
    await settle(harness);
    expect(problems?.querySelector('phx-error')).toBeNull();
    expect(problems?.querySelectorAll('tbody tr')).toHaveLength(1);
    expect(mock.homes).toEqual([{}, only(PROBLEM_LIST)]);
  });

  it('a card the answer does not carry fails instead of loading for ever', async () => {
    const [boot, descriptors] = notesBoot();
    const mock = client(boot, descriptors, {
      home: served(withWidgets(boot, [{ kind: 'props', func: ABOUT }]), descriptors, {
        [ABOUT]: VERSION,
      }),
    });
    const element = html(await render(boot, mock));
    expect(card(element, NOTES)?.querySelector('phx-error')?.textContent).toContain(
      'No such function',
    );
  });

  it('a failed request is one message with a retry instead of the cards', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'stat', func: ZONES_WIDGET },
      { kind: 'props', func: ABOUT },
    ]);
    const answers = served(boot, [descriptor(ZONES_WIDGET), aboutDescriptor()], {
      [ZONES_WIDGET]: statOf(3),
      [ABOUT]: VERSION,
    });
    let down = true;
    const mock = client(boot, [], {
      home: (query) =>
        down
          ? throwError(
              () => new KeelCallError({ code: 'unavailable', key: 'keel.error.unavailable' }),
            )
          : answers(query),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const failure = element.querySelector('[data-home-failure]');
    expect(failure?.textContent).toContain('Temporarily unavailable');
    expect(element.querySelector('keel-home-stat')).toBeNull();
    expect(element.querySelector('phx-widget-card')).toBeNull();

    down = false;
    failure?.querySelector<HTMLButtonElement>('button')?.click();
    await settle(harness);
    await settle(harness);
    expect(element.querySelector('[data-home-failure]')).toBeNull();
    expect(statValue(element)).toBe('3');
    expect(cardFuncs(element)).toEqual([ABOUT]);
    expect(mock.homes).toEqual([{}, {}]);
  });

  it('the timed refresh asks once for the visible cards and badges, keeps the range and the old content, and never overlaps', async () => {
    fakeClock();
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe', badge: 'demo.badge' },
    ];
    const boot = {
      ...withWidgets(
        KEEL_BOOT.one,
        [
          { kind: 'stat', func: ZONES_WIDGET },
          { kind: 'chart', func: STATS_SERIES, query: { series: [{ key: 'a', label: 'a' }] } },
          { kind: 'props', func: ABOUT, hidden: true },
        ],
        tiles,
      ),
      dashboard_refresh: 10,
    };
    const lines = [lineOf('a', 'a', [1, 2])];
    const descriptors = [descriptor(ZONES_WIDGET), descriptor(STATS_SERIES), aboutDescriptor()];
    const gated = gate(
      served(boot, descriptors, {
        [ZONES_WIDGET]: [statOf(3), statOf(4)],
        [STATS_SERIES]: [chartOf('today', lines), chartOf('week', lines)],
      }),
      () => false,
    );
    const mock = client(boot, descriptors, { home: gated.home });
    const harness = await render(boot, mock);
    const element = html(harness);
    pickRange(element, 'week');
    await settle(harness);
    await settle(harness);
    gated.held = () => true;

    jest.advanceTimersByTime(10_000);
    await settle(harness);
    expect(mock.homes).toHaveLength(3);
    expect(mock.homes[2]).toEqual({
      ...only(ZONES_WIDGET, STATS_SERIES, NEW_SITE),
      ranges: { [STATS_SERIES]: 'week' },
    });
    expect(statValue(element)).toBe('3');
    expect(element.querySelectorAll('phx-skeleton')).toHaveLength(0);
    jest.advanceTimersByTime(10_000);
    expect(mock.homes).toHaveLength(3);

    gated.waiting[0].answer.error(new Error('offline'));
    await settle(harness);
    expect(statValue(element)).toBe('3');
    expect(element.querySelector('[data-home-failure]')).toBeNull();
    expect(element.querySelector('phx-error')).toBeNull();

    pickRange(element, 'month');
    await settle(harness);
    jest.advanceTimersByTime(10_000);
    expect(mock.homes[4]).toEqual(only(ZONES_WIDGET, NEW_SITE));
    gated.waiting[2].release();
    await settle(harness);
    expect(statValue(element)).toBe('4');
    expect(gated.waiting[1].answer.observed).toBe(true);
  });

  it('a hidden card is asked for only once the layout that shows it is saved', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'props', func: NOTES, hidden: true },
    ]);
    const mock = client(boot, [aboutDescriptor(), notesDescriptor()], {
      states: { [ABOUT]: VERSION, [NOTES]: propsOf({ notes: ['Added things'] }) },
      answers: PREF_SAVED,
    });
    const saving = new Subject<Envelope>();
    jest.spyOn(mock, 'call').mockReturnValue(saving);
    const harness = await render(boot, mock);
    const element = html(harness);
    await choose(harness, `phx-dropdown-item[data-card="${NOTES}"]`);
    expect(card(element, NOTES)?.querySelector('phx-skeleton')).not.toBeNull();
    expect(mock.homes).toEqual([{}]);

    saving.next(okEnvelope({}));
    saving.complete();
    await settle(harness);
    await settle(harness);
    expect(mock.homes).toEqual([{}, only(NOTES)]);
    expect(card(element, NOTES)?.querySelector('li')?.textContent?.trim()).toBe('Added things');
  });

  it('a layout that cannot be saved is said and the card goes back to hidden', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'props', func: NOTES, hidden: true },
    ]);
    const mock = client(boot, [aboutDescriptor(), notesDescriptor()], {
      states: { [ABOUT]: VERSION },
      answers: {
        [PREF_SET]: errorEnvelope({ code: 'unavailable', key: 'keel.error.unavailable' }),
      },
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    await choose(harness, `phx-dropdown-item[data-card="${NOTES}"]`);
    await settle(harness);
    expect(cardFuncs(element)).toEqual([ABOUT]);
    expect(document.body.textContent).toContain('Temporarily unavailable');
    expect(mock.homes).toEqual([{}]);
  });

  it('shortcuts become tiles that open their screen, and a boot with tiles only still has a home', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe' },
      { screen: 'demo.user.create', label: 'demo.new_user', icon: 'user-plus' },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [], tiles);
    expect(hasDashboard(boot)).toBe(true);
    const mock = client(boot, []);
    const harness = await render(boot, mock);
    const element = html(harness);
    const links = [...element.querySelectorAll<HTMLAnchorElement>('keel-home-tiles a.tile')];
    expect(links.map((link) => link.getAttribute('data-tile'))).toEqual([
      NEW_SITE,
      'demo.user.create',
    ]);
    expect(links[0].getAttribute('href')).toBe(`/f/${NEW_SITE}`);
    expect(element.querySelector('phx-widget-grid')).toBeNull();
    expect(mock.homes).toEqual([]);
  });

  it('a tile is hidden and returned through the settings menu, the layout keeps the choice and its badge is asked for', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe', badge: 'demo.badge' },
      { screen: 'demo.user.create', label: 'demo.new_user', icon: 'user-plus' },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }], tiles);
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      states: { [ZONES_WIDGET]: statOf(3) },
      badges: { [NEW_SITE]: 'new' },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    await choose(harness, `phx-dropdown-item[data-tile="${NEW_SITE}"]`);
    expect(
      [...element.querySelectorAll('keel-home-tiles a.tile')].map((tile) =>
        tile.getAttribute('data-tile'),
      ),
    ).toEqual(['demo.user.create']);

    await choose(harness, 'phx-dropdown-item[data-tile="demo.user.create"]');
    expect(element.querySelector('keel-home-tiles')).toBeNull();
    expect(element.querySelector('[data-empty="tiles"]')?.textContent?.trim()).toBe(
      'Every tile is hidden',
    );

    await choose(harness, `phx-dropdown-item[data-tile="${NEW_SITE}"]`);
    expect(element.querySelectorAll('keel-home-tiles a.tile')).toHaveLength(1);
    expect(mock.homes).toEqual([{}, only(NEW_SITE)]);
    const saved = mock
      .callsOf(PREF_SET)
      .map((call) => call.params as { value: { shortcuts_hidden: string[] } });
    expect(saved.map((call) => call.value.shortcuts_hidden)).toEqual([
      [NEW_SITE],
      [NEW_SITE, 'demo.user.create'],
      ['demo.user.create'],
    ]);
  });

  it('a card is hidden and returned through the settings menu, and hiding every card says so', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5 },
    ]);
    const mock = client(boot, [aboutDescriptor(), descriptor(PROBLEM_LIST)], {
      states: { [ABOUT]: VERSION, [PROBLEM_LIST]: listOf([]) },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    await choose(harness, `phx-dropdown-item[data-card="${ABOUT}"]`);
    expect(cardFuncs(element)).toEqual([PROBLEM_LIST]);
    await choose(harness, `phx-dropdown-item[data-card="${PROBLEM_LIST}"]`);
    expect(cardFuncs(element)).toEqual([]);
    expect(element.querySelector('[data-empty="cards"]')?.textContent?.trim()).toBe(
      'Every card is hidden',
    );
    await choose(harness, 'phx-dropdown-item[data-action="restore"]');
    await settle(harness);
    expect(cardFuncs(element)).toEqual([ABOUT, PROBLEM_LIST]);
    expect(card(element, ABOUT)?.querySelector('phx-prop')).not.toBeNull();
    expect(mock.homes).toEqual([{}, only(ABOUT, PROBLEM_LIST)]);
    const saved = mock
      .callsOf(PREF_SET)
      .map((call) => call.params as { value: { hidden: string[] } });
    expect(saved.map((call) => call.value.hidden)).toEqual([[ABOUT], [ABOUT, PROBLEM_LIST], []]);
  });

  it('collapsing a card is written to the layout and the next boot opens it collapsed', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const mock = client(boot, [aboutDescriptor()], {
      states: { [ABOUT]: VERSION },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    card(element, ABOUT)?.querySelector<HTMLButtonElement>('button.chevron')?.click();
    await settle(harness);
    expect(card(element, ABOUT)?.classList.contains('collapsed')).toBe(true);
    expect(mock.callsOf(PREF_SET).map((call) => call.params)).toEqual([
      {
        key: 'dashboard.layout',
        value: {
          order: [ABOUT],
          hidden: [],
          collapsed: [ABOUT],
          shortcuts_hidden: [],
          refresh: 60,
        },
      },
    ]);
    harness.fixture.destroy();
    TestBed.resetTestingModule();

    const again = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT, collapsed: true }]);
    const next = client(again, [aboutDescriptor()], { states: { [ABOUT]: VERSION } });
    const reopened = html(await render(again, next));
    expect(card(reopened, ABOUT)?.classList.contains('collapsed')).toBe(true);
  });

  it('the refresh period is chosen in the menu and written to the layout', async () => {
    const boot = {
      ...withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }]),
      dashboard_refresh: 30,
    };
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      states: { [ZONES_WIDGET]: statOf(3) },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(element.querySelector('keel-home')?.getAttribute('data-refresh')).toBe('30');
    element.querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
    await settle(harness);
    const checked = overlay('phx-dropdown-item[role="menuitemradio"]').filter(
      (item) => item.getAttribute('aria-checked') === 'true',
    );
    expect(checked.map((item) => item.getAttribute('data-refresh'))).toEqual(['30']);
    overlay('phx-dropdown-item[data-refresh="0"]')[0]?.click();
    await settle(harness);
    expect(element.querySelector('keel-home')?.getAttribute('data-refresh')).toBe('0');
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { refresh: number } }).value.refresh),
    ).toEqual([0]);
  });

  function column(element: HTMLElement, id: string): (string | null)[] {
    return [
      ...element.querySelectorAll(`phx-widget-grid[data-column="${id}"] phx-widget-card`),
    ].map((entry) => entry.getAttribute('data-widget-func'));
  }

  function asideScene(): [Boot, KeelMockClient] {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5, aside: true },
      { kind: 'props', func: NOTES },
    ]);
    const mock = client(boot, [aboutDescriptor(), notesDescriptor(), descriptor(PROBLEM_LIST)], {
      states: {
        [ABOUT]: VERSION,
        [NOTES]: propsOf({ notes: ['Added things'] }),
        [PROBLEM_LIST]: listOf([]),
      },
      answers: PREF_SAVED,
    });
    return [boot, mock];
  }

  it('cards flagged aside fill the right column and the rest the left, and a drag in a column writes the order of both', async () => {
    const [boot, mock] = asideScene();
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(column(element, 'main')).toEqual([ABOUT, NOTES]);
    expect(column(element, 'aside')).toEqual([PROBLEM_LIST]);

    const grids = harness.fixture.debugElement.queryAll(By.directive(PhxWidgetGridComponent));
    expect(grids).toHaveLength(2);
    grids[0].injector
      .get(CdkDropList)
      .dropped.emit({ previousIndex: 0, currentIndex: 1 } as CdkDragDrop<unknown>);
    await settle(harness);
    expect(column(element, 'main')).toEqual([NOTES, ABOUT]);
    expect(column(element, 'aside')).toEqual([PROBLEM_LIST]);
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { order: string[] } }).value.order),
    ).toEqual([[NOTES, ABOUT, PROBLEM_LIST]]);

    grids[1].injector
      .get(CdkDropList)
      .dropped.emit({ previousIndex: 0, currentIndex: 0 } as CdkDragDrop<unknown>);
    await settle(harness);
    expect(mock.callsOf(PREF_SET)).toHaveLength(1);
  });

  it('a card dropped in the other column moves there and the order of both columns and the right column are written', async () => {
    const [boot, mock] = asideScene();
    const harness = await render(boot, mock);
    const element = html(harness);
    const [main, aside] = harness.fixture.debugElement
      .queryAll(By.directive(PhxWidgetGridComponent))
      .map((grid) => grid.injector.get(CdkDropList));
    aside.dropped.emit({
      previousContainer: main,
      container: aside,
      previousIndex: 0,
      currentIndex: 0,
    } as CdkDragDrop<unknown>);
    await settle(harness);
    expect(column(element, 'main')).toEqual([NOTES]);
    expect(column(element, 'aside')).toEqual([ABOUT, PROBLEM_LIST]);
    expect(
      mock.callsOf(PREF_SET).map((call) => {
        const value = (call.params as { value: { order: string[]; aside: string[] } }).value;
        return [value.order, value.aside];
      }),
    ).toEqual([
      [
        [NOTES, ABOUT, PROBLEM_LIST],
        [ABOUT, PROBLEM_LIST],
      ],
    ]);
  });

  it.each([
    ['never named the right column does not name it', false, undefined],
    ['named the right column keeps naming it', true, [PROBLEM_LIST]],
  ])('a layout that %s', async (_name, named, expected) => {
    const boot = {
      ...withWidgets(KEEL_BOOT.one, [
        { kind: 'props', func: ABOUT },
        { kind: 'list', func: PROBLEM_LIST, limit: 5, aside: true },
      ]),
      ...(named ? { dashboard_aside: [PROBLEM_LIST] } : {}),
    };
    const mock = client(boot, [aboutDescriptor(), descriptor(PROBLEM_LIST)], {
      states: { [ABOUT]: VERSION, [PROBLEM_LIST]: listOf([]) },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    card(html(harness), ABOUT)?.querySelector<HTMLButtonElement>('button.chevron')?.click();
    await settle(harness);
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { aside?: string[] } }).value.aside),
    ).toEqual([expected]);
  });

  it('the_widget_order_follows_the_preference_and_a_drag_writes_it', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5 },
      { kind: 'stat', func: ACCOUNTS_WIDGET, hidden: true },
    ]);
    const mock = client(
      boot,
      [aboutDescriptor(), descriptor(PROBLEM_LIST), descriptor(ACCOUNTS_WIDGET)],
      { states: { [ABOUT]: VERSION, [PROBLEM_LIST]: listOf([]) }, answers: PREF_SAVED },
    );
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(cardFuncs(element)).toEqual([ABOUT, PROBLEM_LIST]);
    expect(element.querySelector('keel-home')?.getAttribute('data-order')).toBe(
      `${ABOUT} ${PROBLEM_LIST}`,
    );
    expect(element.querySelector('keel-home-stat')).toBeNull();

    const grid = harness.fixture.debugElement.query(By.directive(PhxWidgetGridComponent));
    grid.injector
      .get(CdkDropList)
      .dropped.emit({ previousIndex: 0, currentIndex: 1 } as CdkDragDrop<unknown>);
    await settle(harness);

    expect(cardFuncs(element)).toEqual([PROBLEM_LIST, ABOUT]);
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { order: string[]; hidden: string[] } }).value),
    ).toEqual([
      expect.objectContaining({
        order: [PROBLEM_LIST, ABOUT, ACCOUNTS_WIDGET],
        hidden: [ACCOUNTS_WIDGET],
      }),
    ]);
  });
});

describe('the offer on the home page', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('stands above the tiles, is hidden into the layout and returns from the settings', async () => {
    const tiles: BootShortcut[] = [{ screen: NEW_SITE, label: 'demo.new_site', icon: 'globe' }];
    const boot = withWidgets(KEEL_BOOT.one, [OFFER_WIDGET], tiles);
    const mock = client(boot, [offerDescriptor()], {
      states: {
        [OFFER]: offerOf([
          offerItem('wordpress', { disabled: true, note: 'Not enough memory' }),
          offerItem('gitea', { main: true }),
        ]),
      },
      answers: PREF_SAVED,
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const block = element.querySelector('keel-home-offer');
    const below = element.querySelector('keel-home-tiles') as Node;
    expect(block?.compareDocumentPosition(below)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(block?.querySelector('h2')?.textContent?.trim()).toBe('Install your first application');
    expect(block?.querySelector<HTMLAnchorElement>('a.more')?.getAttribute('href')).toBe(
      `/f/${CATALOG}`,
    );
    expect(element.querySelector('phx-widget-card')).toBeNull();
    expect(element.querySelector('[data-empty="cards"]')).toBeNull();
    const button = (id: string): HTMLButtonElement | null =>
      element.querySelector(`[data-offer="${id}"] button`);
    expect(button('wordpress')?.disabled).toBe(true);
    expect(button('wordpress')?.classList).not.toContain('appearance_primary');
    expect(button('gitea')?.classList).toContain('appearance_primary');
    expect(element.querySelector('[data-offer="wordpress"]')?.textContent).toContain(
      'Not enough memory',
    );

    element.querySelector<HTMLButtonElement>('keel-home-offer button.hide')?.click();
    await settle(harness);
    expect(element.querySelector('keel-home-offer')).toBeNull();
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { hidden: string[] } }).value.hidden),
    ).toEqual([[OFFER]]);

    await choose(harness, `phx-dropdown-item[data-card="${OFFER}"]`);
    await settle(harness);
    expect(element.querySelector('keel-home-offer')).not.toBeNull();
    expect(mock.homes).toEqual([{}, only(OFFER)]);

    button('gitea')?.click();
    await harness.fixture.whenStable();
    expect(TestBed.inject(Router).url).toBe('/f/hosting.app.install?app=gitea');
  });

  it.each([
    ['has nothing to offer', offerOf([])],
    ['is still being read', LATE],
    ['could not be read', BROKEN],
  ])('draws nothing when it %s', async (_, state) => {
    const boot = withWidgets(KEEL_BOOT.one, [OFFER_WIDGET, { kind: 'props', func: ABOUT }]);
    const mock = client(boot, [offerDescriptor(), aboutDescriptor()], {
      states: { [OFFER]: state, [ABOUT]: VERSION },
    });
    const element = html(await render(boot, mock));
    expect(element.querySelector('keel-home-offer')).toBeNull();
    expect(cardFuncs(element)).toEqual([ABOUT]);
  });

  it('is not listed in the settings when it has nothing to offer', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [OFFER_WIDGET, { kind: 'props', func: ABOUT }]);
    const mock = client(boot, [offerDescriptor(), aboutDescriptor()], {
      states: { [OFFER]: offerOf([]), [ABOUT]: VERSION },
    });
    const harness = await render(boot, mock);
    html(harness).querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
    await settle(harness);
    expect(overlay(`phx-dropdown-item[data-card="${ABOUT}"]`)).toHaveLength(1);
    expect(overlay(`phx-dropdown-item[data-card="${OFFER}"]`)).toHaveLength(0);
  });
});

describe('the chart axis labels', () => {
  it('tells a label with a fraction from a whole number in either decimal mark', () => {
    expect(['0 %', '25 %', '100 %', '1,000', '50'].map(isFractionLabel)).toEqual([
      false,
      false,
      false,
      false,
      false,
    ]);
    expect(['18.8 %', '12,5 %', '6.3', '0.25'].map(isFractionLabel)).toEqual([
      true,
      true,
      true,
      true,
    ]);
  });
});

describe('the chart points', () => {
  it('keeps the peak and the last instant of every chunk when a line has more points than the plot takes', () => {
    const times = Array.from({ length: 10 }, (_, index) => index * 60_000);
    const values = [[0, 0, 9, 0, 0, 0, 0, 0, 0, 1]];
    expect(thinned({ times, values }, 5)).toEqual({
      times: [60_000, 180_000, 300_000, 420_000, 540_000],
      values: [[0, 9, 0, 0, 1]],
    });
    expect(thinned({ times, values }, 10)).toEqual({ times, values });
  });
});

describe('the refresh clock', () => {
  const PERIOD = 30;

  function hiddenPage(hidden: boolean): Document {
    const page = document.implementation.createHTMLDocument('refresh');
    Object.defineProperty(page, 'hidden', { configurable: true, get: () => hidden });
    return page;
  }

  afterEach(() => jest.useRealTimers());

  it('runs every period, never twice at once and stops when stopped', async () => {
    jest.useFakeTimers();
    let release: () => void = () => undefined;
    let runs = 0;
    const clock = startRefresh(
      PERIOD,
      {
        run: () => {
          runs += 1;
          return new Promise<void>((done) => {
            release = done;
          });
        },
      },
      hiddenPage(false),
    );
    jest.advanceTimersByTime(PERIOD * 1000);
    expect(runs).toBe(1);
    jest.advanceTimersByTime(PERIOD * 3000);
    expect(runs).toBe(1);
    release();
    await Promise.resolve();
    await Promise.resolve();
    jest.advanceTimersByTime(PERIOD * 1000);
    expect(runs).toBe(2);
    clock.stop();
    release();
    jest.advanceTimersByTime(PERIOD * 5000);
    expect(runs).toBe(2);
  });

  it('does not run while the tab is hidden and catches up once it is shown', () => {
    jest.useFakeTimers();
    let hidden = true;
    const page = document.implementation.createHTMLDocument('refresh');
    Object.defineProperty(page, 'hidden', { configurable: true, get: () => hidden });
    let runs = 0;
    startRefresh(
      PERIOD,
      {
        run: () => {
          runs += 1;
          return Promise.resolve();
        },
      },
      page,
    );
    jest.advanceTimersByTime(PERIOD * 4000);
    expect(runs).toBe(0);
    hidden = false;
    page.dispatchEvent(new Event('visibilitychange'));
    expect(runs).toBe(1);
  });

  it('a period of zero never starts a clock', () => {
    jest.useFakeTimers();
    let runs = 0;
    startRefresh(
      0,
      {
        run: () => {
          runs += 1;
          return Promise.resolve();
        },
      },
      hiddenPage(false),
    );
    jest.advanceTimersByTime(3_600_000);
    expect(runs).toBe(0);
  });
});
