import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { CdkDropList, type CdkDragDrop } from '@angular/cdk/drag-drop';
import { TestBed } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelClient, PROBLEM_LIST, type Problem } from '@globalart/keel/client';
import type { Boot, BootShortcut, BootWidget, Descriptor, Messages } from '@globalart/keel/meta';
import { hasDashboard, keelProviders } from '@globalart/keel/shell';
import {
  KEEL_BOOT,
  KeelMockClient,
  errorEnvelope,
  okEnvelope,
  pageEnvelope,
} from '@globalart/keel/testing';
import { isFractionLabel, thinned } from './home/chart';
import { startRefresh } from './home/refresh';
import { PhxToastService, PhxWidgetGridComponent } from '@globalart/phoenix-ui';

const DUMP = resolve(__dirname, '../../../../../contracts/dump/admin/functions');
const ACCOUNT = '01J8A0000000000000000000A2';
const ZONES_WIDGET = 'dns.widget.zones';
const ACCOUNTS_WIDGET = 'keel.widget.accounts';
const PREF_SET = 'settings.pref.set';
const STATS_SERIES = 'stats.series';
const ABOUT = 'demo.about';
const NEW_SITE = 'demo.site.create';
const TASK_LIST = 'task.list';

const EN: Messages = {
  menu: { system: 'System', demo: 'Demo' },
  product: { demo: { brand: 'Keel Demo' } },
  keel: {
    brand: 'Keel',
    level: { admin: 'Administrator' },
    shell: {
      rail: { notifications: 'Notifications', tasks: 'Tasks', help: 'Help' },
      home: {
        title: 'Home',
        settings: 'Home settings',
        open: 'Open {title}',
        restore: 'Show all hidden cards',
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

function cardFuncs(element: HTMLElement): (string | null)[] {
  return [...element.querySelectorAll('phx-widget-card')].map((card) =>
    card.getAttribute('data-widget-func'),
  );
}

function overlay(selector: string): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(`.cdk-overlay-container ${selector}`)];
}

async function settle(harness: RouterTestingHarness): Promise<void> {
  await harness.fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  harness.detectChanges();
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

async function render(boot: Boot, client: KeelMockClient): Promise<RouterTestingHarness> {
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  const harness = await RouterTestingHarness.create();
  await harness.navigateByUrl('/');
  await settle(harness);
  await settle(harness);
  return harness;
}

function client(boot: Boot, descriptors: Descriptor[], answers: Record<string, never | object>) {
  return new KeelMockClient({
    boot,
    descriptors,
    catalogue: { lang: 'en', messages: EN },
    answers: answers as never,
  });
}

function seriesAnswer(key: string, unit: string, values: number[]) {
  return okEnvelope({
    key,
    unit,
    resolution: 'raw',
    points: values.map((value, minute) => ({
      at: new Date(Date.UTC(2026, 11, 24, 10, minute)).toISOString(),
      value,
      min: value,
      max: value,
      sum: value,
      count: 1,
    })),
  });
}

function html(harness: RouterTestingHarness): HTMLElement {
  return harness.fixture.nativeElement;
}

describe('the home dashboard', () => {
  afterEach(() => {
    jest.useRealTimers();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('a list widget renders one card with its first rows, the fixed filter and a link to the screen', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      {
        kind: 'list',
        func: PROBLEM_LIST,
        title: 'demo.signins',
        limit: 5,
        query: { filters: [{ key: 'severity', value: 'warning' }] },
      },
    ]);
    expect(hasDashboard(boot)).toBe(true);
    const rows = [1, 2, 3, 4, 5, 6, 7].map((count) => problem(`demo.problem.${count}`, count));
    const mock = client(boot, [load<Descriptor>(`${PROBLEM_LIST}.json`)], {
      [PROBLEM_LIST]: pageEnvelope(rows.slice(0, 5)),
      'keel.account.options': okEnvelope({ data: [], more: false }),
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
    const asked = mock.callsOf(PROBLEM_LIST).map((call) => call.params as { pageSize?: number });
    expect(asked.some((params) => params.pageSize === 5)).toBe(true);
    expect(asked.find((params) => params.pageSize === 5)).toMatchObject({
      filters: [{ key: 'severity', value: 'warning' }],
    });

    link?.click();
    await harness.fixture.whenStable();
    expect(TestBed.inject(Router).url).toBe(`/f/${PROBLEM_LIST}`);
  });

  it('a boot without widgets and without tiles redirects to the first menu item', async () => {
    const boot = withWidgets(KEEL_BOOT.none, []);
    expect(hasDashboard(boot)).toBe(false);
    const harness = await render(boot, client(boot, [], {}));
    expect(TestBed.inject(Router).url).toBe(`/f/${boot.menu[0].items[0].func}`);
    expect(html(harness).querySelector('keel-home')).toBeNull();
  });

  it('a stat widget is a tile with its number, its note and a sparkline of the series', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }]);
    const points = [9, 10, 12].map((value, day) => ({
      at: `2026-09-2${day}T00:00:00Z`,
      value,
      min: value,
      max: value,
      sum: value,
      count: 1,
    }));
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      [ZONES_WIDGET]: okEnvelope({
        value: 1234,
        unit: 'count',
        series: 'dns.zones.total',
        note: 'received from other servers: 3',
      }),
      [STATS_SERIES]: okEnvelope({
        key: 'dns.zones.total',
        unit: 'count',
        resolution: 'hour',
        points,
      }),
    });
    const element = html(await render(boot, mock));
    const tile = element.querySelector(`keel-home-stat[data-widget-func="${ZONES_WIDGET}"]`);
    expect(tile?.getAttribute('data-widget-kind')).toBe('stat');
    expect(tile?.querySelector('[data-stat-value]')?.textContent?.trim()).toBe('1,234');
    expect(tile?.querySelector('.label')?.textContent?.trim()).toBe('Zones');
    expect(tile?.querySelector('[data-stat-note]')?.textContent?.trim()).toBe(
      'received from other servers: 3',
    );
    expect(element.querySelector('phx-widget-card')).toBeNull();
    const sparkline = tile?.querySelector('keel-sparkline');
    expect(sparkline?.getAttribute('data-points')).toBe('3');
    expect(sparkline?.querySelector('svg')?.getAttribute('aria-label')).toBe('Last 7 days');
    const asked = mock.callsOf(STATS_SERIES).map((call) => call.params);
    expect(asked).toHaveLength(1);
    const { from, to } = asked[0] as { from: string; to: string };
    expect(Date.parse(to) - Date.parse(from)).toBe(7 * 86_400_000);
  });

  it('a props widget shows the rows of its object and its action button runs the function and reloads', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const mock = client(boot, [aboutDescriptor()], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.about.check': okEnvelope({}),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const card = element.querySelector(`phx-widget-card[data-widget-func="${ABOUT}"]`);
    expect(card?.getAttribute('data-widget-kind')).toBe('props');
    const values = [...(card?.querySelectorAll('phx-prop .value-text') ?? [])].map((cell) =>
      cell.textContent?.trim(),
    );
    expect(values).toEqual(['0.6.0', 'stable']);
    expect(card?.querySelector('a.open')?.getAttribute('href')).toBe(`/f/${ABOUT}`);
    const button = card?.querySelector<HTMLButtonElement>('button[data-action="check"]');
    expect(button).not.toBeNull();
    button?.click();
    await settle(harness);
    expect(mock.callsOf('demo.about.check')).toHaveLength(1);
    expect(mock.callsOf(ABOUT).length).toBeGreaterThanOrEqual(2);
  });

  it('a card whose widget names another screen links to that screen and says its title', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT, screen: PROBLEM_LIST }]);
    const mock = client(boot, [aboutDescriptor(), descriptor(PROBLEM_LIST)], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
    });
    const element = html(await render(boot, mock));
    const link = element.querySelector<HTMLAnchorElement>(`phx-widget-card a.open`);
    expect(link?.getAttribute('href')).toBe(`/f/${PROBLEM_LIST}`);
    expect(link?.textContent?.trim()).toBe('Open Problems');
  });

  it('a props value shows a fill bar from its share field and a badge in the tone of its tone field, and the two fields stay out of the rows', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const base = aboutDescriptor();
    const described = {
      ...base,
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
      [ABOUT]: okEnvelope({
        memory: '457 MiB of 8.0 GiB',
        memory_share: 0.06,
        available: '0.6.1',
        tone: 'warning',
      }),
    });
    const card = html(await render(boot, mock)).querySelector(
      `phx-widget-card[data-widget-func="${ABOUT}"]`,
    );
    expect(card?.querySelectorAll('phx-prop')).toHaveLength(2);
    expect(card?.querySelector('phx-progress-bar')).not.toBeNull();
    const badge = card?.querySelector('.badge');
    expect(badge?.textContent?.trim()).toBe('0.6.1');
    expect(badge?.getAttribute('data-tone')).toBe('warning');
  });

  function notesBoot(): [Boot, Descriptor[]] {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'props', func: 'demo.notes' },
    ]);
    const notes = {
      ...aboutDescriptor(),
      name: 'demo.notes',
      ui: { title: 'demo.notes.title' },
      result: {
        type: 'object',
        properties: { notes: { type: 'array', items: { type: 'string' } } },
      },
    } as Descriptor;
    return [boot, [aboutDescriptor(), notes]];
  }

  it('a props value that is a list of lines shows as bullets', async () => {
    const [boot, descriptors] = notesBoot();
    const mock = client(boot, descriptors, {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: ['Added things', 'Fixed it'] }),
    });
    const element = html(await render(boot, mock));
    const lines = [
      ...element.querySelectorAll('phx-widget-card[data-widget-func="demo.notes"] li'),
    ];
    expect(lines.map((line) => line.textContent?.trim())).toEqual(['Added things', 'Fixed it']);
    const card = element.querySelector('phx-widget-card[data-widget-func="demo.notes"]');
    expect(card?.querySelector('phx-prop')).toBeNull();
    expect(card?.querySelector('ul.lone')).not.toBeNull();
    expect(
      element.querySelector(`phx-widget-card[data-widget-func="${ABOUT}"] ul.lone`),
    ).toBeNull();
  });

  it('a stacked props card puts the label of every value above it', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT, stacked: true },
      { kind: 'props', func: 'demo.notes' },
    ]);
    const [, descriptors] = notesBoot();
    const mock = client(boot, descriptors, {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: ['Added things'] }),
    });
    const element = html(await render(boot, mock));
    const stacked = (func: string) =>
      element.querySelectorAll(`phx-widget-card[data-widget-func="${func}"] phx-prop.stacked`);
    expect(stacked(ABOUT)).toHaveLength(2);
    expect(stacked('demo.notes')).toHaveLength(0);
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
      [TASK_LIST]: pageEnvelope(rows),
      'keel.account.options': okEnvelope({ data: [], more: false }),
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
      [PROBLEM_LIST]: pageEnvelope([problem('demo.problem.1', 1)]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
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
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: [] }),
    });
    expect(cardFuncs(html(await render(boot, mock)))).toEqual([ABOUT]);
  });

  it('a tile shows the text its badge function answers and none when the function answers null or fails', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe', badge: 'demo.badge' },
      {
        screen: 'demo.user.create',
        label: 'demo.new_user',
        icon: 'user-plus',
        badge: 'demo.empty',
      },
      { screen: 'demo.zone.create', label: 'demo.new_zone', icon: 'globe', badge: 'demo.broken' },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [], tiles);
    const mock = client(boot, [], {
      'demo.badge': okEnvelope({ text: '0.6.1 available' }),
      'demo.empty': okEnvelope({ text: null }),
      'demo.broken': errorEnvelope({ code: 'internal', key: 'keel.error.internal' }),
    });
    const element = html(await render(boot, mock));
    const badges = [...element.querySelectorAll('keel-home-tiles a.tile')].map(
      (tile) => tile.querySelector('[data-tile-badge]')?.textContent?.trim() ?? null,
    );
    expect(badges).toEqual(['0.6.1 available', null, null]);
  });

  it('a chart widget plots its series for Today by raw samples and for Week and 30 days by hours', async () => {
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
    const mock = client(boot, [descriptor(STATS_SERIES)], {
      [STATS_SERIES]: [
        seriesAnswer('host.cpu.busy', 'percent', [1, 2, 3]),
        seriesAnswer('host.memory.used', 'percent', [10, 11, 12]),
      ],
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const card = element.querySelector(`phx-widget-card[data-widget-func="${STATS_SERIES}"]`);
    expect(card?.getAttribute('data-widget-kind')).toBe('chart');
    expect(card?.querySelector('.title__text')?.textContent?.trim()).toBe('demo.resources');
    const first = mock.callsOf(STATS_SERIES).map((call) => call.params as Record<string, string>);
    expect(first.map((params) => params['key'])).toEqual(['host.cpu.busy', 'host.memory.used']);
    expect(first.every((params) => params['resolution'] === 'raw')).toBe(true);
    expect(Date.parse(first[0]['to']) - Date.parse(first[0]['from'])).toBe(86_400_000);
    const pills = [...(card?.querySelectorAll('[role="radio"]') ?? [])];
    expect(pills.map((pill) => pill.textContent?.trim())).toEqual(['Today', 'Week', '30 days']);
    expect(pills.map((pill) => pill.getAttribute('aria-checked'))).toEqual([
      'true',
      'false',
      'false',
    ]);
    const summary = [...(card?.querySelectorAll('[data-chart-summary] li') ?? [])].map((line) =>
      line.textContent?.trim(),
    );
    expect(summary).toEqual([
      'demo.cpu: 3 % now, from 1 % to 3 %',
      'demo.memory: 12 % now, from 10 % to 12 %',
    ]);
    expect(card?.querySelectorAll('[data-chart-summary] li')).toHaveLength(2);

    (pills[1] as HTMLButtonElement).click();
    await settle(harness);
    await settle(harness);
    const later = mock
      .callsOf(STATS_SERIES)
      .slice(2)
      .map((call) => call.params as Record<string, string>);
    expect(later).toHaveLength(2);
    expect(later.every((params) => params['resolution'] === 'hour')).toBe(true);
    expect(Date.parse(later[0]['to']) - Date.parse(later[0]['from'])).toBe(7 * 86_400_000);
    const checked = [...(element.querySelectorAll('[role="radio"]') ?? [])].map((pill) =>
      pill.getAttribute('aria-checked'),
    );
    expect(checked).toEqual(['false', 'true', 'false']);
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
      [STATS_SERIES]: seriesAnswer('host.cpu.busy', 'percent', []),
    });
    const element = html(await render(boot, mock));
    expect(element.querySelector('phx-chart .empty')?.textContent?.trim()).toBe(
      'No data for this period',
    );
  });

  it('a widget that fails shows its error with a retry in its own card and leaves the others alone', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'stat', func: ZONES_WIDGET },
    ]);
    const mock = client(boot, [aboutDescriptor(), descriptor(ZONES_WIDGET)], {
      [ABOUT]: [
        errorEnvelope({ code: 'internal', key: 'keel.error.internal' }),
        okEnvelope({ version: '0.6.0', channel: 'stable' }),
      ],
      [ZONES_WIDGET]: okEnvelope({ value: 3, unit: 'count' }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const card = element.querySelector(`phx-widget-card[data-widget-func="${ABOUT}"]`);
    expect(card?.querySelector('phx-error')).not.toBeNull();
    expect(element.querySelector('keel-home-stat [data-stat-value]')?.textContent?.trim()).toBe(
      '3',
    );
    card?.querySelector<HTMLButtonElement>('phx-error button')?.click();
    await settle(harness);
    expect(card?.querySelector('phx-error')).toBeNull();
    expect(card?.querySelector('phx-prop')).not.toBeNull();
  });

  it.each([
    [true, true],
    [false, false],
  ])(
    'a list widget with headerless %s marks its card as headerless %s',
    async (headerless, marked) => {
      const boot = withWidgets(KEEL_BOOT.one, [
        { kind: 'list', func: PROBLEM_LIST, limit: 5, ...(headerless ? { headerless } : {}) },
      ]);
      const mock = client(boot, [load<Descriptor>(`${PROBLEM_LIST}.json`)], {
        [PROBLEM_LIST]: pageEnvelope([problem('demo.problem.1', 1)]),
        'keel.account.options': okEnvelope({ data: [], more: false }),
      });
      const element = html(await render(boot, mock));
      expect(element.querySelector('keel-home-list')?.classList.contains('headerless')).toBe(
        marked,
      );
    },
  );

  it('a list widget whose call fails shows the error in its card and a retry loads the rows again', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'list', func: PROBLEM_LIST, limit: 5 }]);
    const mock = client(boot, [load<Descriptor>(`${PROBLEM_LIST}.json`)], {
      [PROBLEM_LIST]: [
        pageEnvelope([]),
        errorEnvelope({ code: 'internal', key: 'keel.error.internal' }),
        pageEnvelope([problem('demo.problem.1', 1)]),
      ],
      'keel.account.options': okEnvelope({ data: [], more: false }),
    });
    const harness = await render(boot, mock);
    const card = html(harness).querySelector(`phx-widget-card[data-widget-func="${PROBLEM_LIST}"]`);
    expect(card?.querySelector('phx-error')).not.toBeNull();
    card?.querySelector<HTMLButtonElement>('phx-error button')?.click();
    await settle(harness);
    await settle(harness);
    expect(card?.querySelector('phx-error')).toBeNull();
  });

  it('shortcuts become tiles that open their screen, and a boot with tiles only still has a home', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe' },
      { screen: 'demo.user.create', label: 'demo.new_user', icon: 'user-plus' },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [], tiles);
    expect(hasDashboard(boot)).toBe(true);
    const harness = await render(boot, client(boot, [], {}));
    const element = html(harness);
    const links = [...element.querySelectorAll<HTMLAnchorElement>('keel-home-tiles a.tile')];
    expect(links.map((link) => link.getAttribute('data-tile'))).toEqual([
      NEW_SITE,
      'demo.user.create',
    ]);
    expect(links[0].getAttribute('href')).toBe(`/f/${NEW_SITE}`);
    expect(element.querySelector('phx-widget-grid')).toBeNull();
  });

  it('a tile is hidden and returned through the settings menu and the layout keeps the choice', async () => {
    const tiles: BootShortcut[] = [
      { screen: NEW_SITE, label: 'demo.new_site', icon: 'globe' },
      { screen: 'demo.user.create', label: 'demo.new_user', icon: 'user-plus' },
    ];
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }], tiles);
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      [ZONES_WIDGET]: okEnvelope({ value: 3, unit: 'count' }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    element.querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
    await settle(harness);
    overlay(`phx-dropdown-item[data-tile="${NEW_SITE}"]`)[0]?.click();
    await settle(harness);
    expect(
      [...element.querySelectorAll('keel-home-tiles a.tile')].map((tile) =>
        tile.getAttribute('data-tile'),
      ),
    ).toEqual(['demo.user.create']);

    element.querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
    await settle(harness);
    overlay('phx-dropdown-item[data-tile="demo.user.create"]')[0]?.click();
    await settle(harness);
    expect(element.querySelector('keel-home-tiles')).toBeNull();
    expect(element.querySelector('[data-empty="tiles"]')?.textContent?.trim()).toBe(
      'Every tile is hidden',
    );

    element.querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
    await settle(harness);
    overlay(`phx-dropdown-item[data-tile="${NEW_SITE}"]`)[0]?.click();
    await settle(harness);
    expect(element.querySelectorAll('keel-home-tiles a.tile')).toHaveLength(1);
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
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const open = async (): Promise<void> => {
      element.querySelector<HTMLButtonElement>('button[data-action="home-settings"]')?.click();
      await settle(harness);
    };
    await open();
    overlay(`phx-dropdown-item[data-card="${ABOUT}"]`)[0]?.click();
    await settle(harness);
    expect(cardFuncs(element)).toEqual([PROBLEM_LIST]);
    await open();
    overlay(`phx-dropdown-item[data-card="${PROBLEM_LIST}"]`)[0]?.click();
    await settle(harness);
    expect(cardFuncs(element)).toEqual([]);
    expect(element.querySelector('[data-empty="cards"]')?.textContent?.trim()).toBe(
      'Every card is hidden',
    );
    await open();
    overlay('phx-dropdown-item[data-action="restore"]')[0]?.click();
    await settle(harness);
    expect(cardFuncs(element)).toEqual([ABOUT, PROBLEM_LIST]);
    expect(
      element.querySelector('phx-widget-card[data-widget-func="demo.about"] phx-prop'),
    ).not.toBeNull();
    const saved = mock
      .callsOf(PREF_SET)
      .map((call) => call.params as { value: { hidden: string[] } });
    expect(saved.map((call) => call.value.hidden)).toEqual([[ABOUT], [ABOUT, PROBLEM_LIST], []]);
  });

  it('collapsing a card is written to the layout and the next boot opens it collapsed', async () => {
    const boot = withWidgets(KEEL_BOOT.one, [{ kind: 'props', func: ABOUT }]);
    const mock = client(boot, [aboutDescriptor()], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    element
      .querySelector<HTMLButtonElement>(
        `phx-widget-card[data-widget-func="${ABOUT}"] button.chevron`,
      )
      ?.click();
    await settle(harness);
    expect(
      element
        .querySelector(`phx-widget-card[data-widget-func="${ABOUT}"]`)
        ?.classList.contains('collapsed'),
    ).toBe(true);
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
    const next = client(again, [aboutDescriptor()], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
    });
    const reopened = html(await render(again, next));
    expect(
      reopened
        .querySelector(`phx-widget-card[data-widget-func="${ABOUT}"]`)
        ?.classList.contains('collapsed'),
    ).toBe(true);
  });

  it('the refresh period is chosen in the menu, written to the layout and runs the data widgets again', async () => {
    const boot = {
      ...withWidgets(KEEL_BOOT.one, [{ kind: 'stat', func: ZONES_WIDGET }]),
      dashboard_refresh: 30,
    };
    const mock = client(boot, [descriptor(ZONES_WIDGET)], {
      [ZONES_WIDGET]: okEnvelope({ value: 3, unit: 'count' }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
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

  it('cards flagged aside fill the right column and the rest the left, and a drag in a column writes the order of both', async () => {
    const [, descriptors] = notesBoot();
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5, aside: true },
      { kind: 'props', func: 'demo.notes' },
    ]);
    const mock = client(boot, [...descriptors, descriptor(PROBLEM_LIST)], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: ['Added things'] }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const column = (id: string) =>
      [...element.querySelectorAll(`phx-widget-grid[data-column="${id}"] phx-widget-card`)].map(
        (card) => card.getAttribute('data-widget-func'),
      );
    expect(column('main')).toEqual([ABOUT, 'demo.notes']);
    expect(column('aside')).toEqual([PROBLEM_LIST]);

    const grids = harness.fixture.debugElement.queryAll(By.directive(PhxWidgetGridComponent));
    expect(grids).toHaveLength(2);
    grids[0].injector
      .get(CdkDropList)
      .dropped.emit({ previousIndex: 0, currentIndex: 1 } as CdkDragDrop<unknown>);
    await settle(harness);
    expect(column('main')).toEqual(['demo.notes', ABOUT]);
    expect(column('aside')).toEqual([PROBLEM_LIST]);
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { order: string[] } }).value.order),
    ).toEqual([['demo.notes', ABOUT, PROBLEM_LIST]]);

    grids[1].injector
      .get(CdkDropList)
      .dropped.emit({ previousIndex: 0, currentIndex: 0 } as CdkDragDrop<unknown>);
    await settle(harness);
    expect(mock.callsOf(PREF_SET)).toHaveLength(1);
  });

  it('a card dropped in the other column moves there and the order of both columns and the right column are written', async () => {
    const [, descriptors] = notesBoot();
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'props', func: ABOUT },
      { kind: 'list', func: PROBLEM_LIST, limit: 5, aside: true },
      { kind: 'props', func: 'demo.notes' },
    ]);
    const mock = client(boot, [...descriptors, descriptor(PROBLEM_LIST)], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: ['Added things'] }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    const element = html(harness);
    const column = (id: string) =>
      [...element.querySelectorAll(`phx-widget-grid[data-column="${id}"] phx-widget-card`)].map(
        (card) => card.getAttribute('data-widget-func'),
      );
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
    expect(column('main')).toEqual(['demo.notes']);
    expect(column('aside')).toEqual([ABOUT, PROBLEM_LIST]);
    expect(
      mock.callsOf(PREF_SET).map((call) => {
        const value = (call.params as { value: { order: string[]; aside: string[] } }).value;
        return [value.order, value.aside];
      }),
    ).toEqual([
      [
        ['demo.notes', ABOUT, PROBLEM_LIST],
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
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
      [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
    });
    const harness = await render(boot, mock);
    html(harness)
      .querySelector<HTMLButtonElement>(
        `phx-widget-card[data-widget-func="${ABOUT}"] button.chevron`,
      )
      ?.click();
    await settle(harness);
    expect(
      mock
        .callsOf(PREF_SET)
        .map((call) => (call.params as { value: { aside?: string[] } }).value.aside),
    ).toEqual([expected]);
  });

  it('a saved order of a column keeps its cards in the column they belong to', async () => {
    const [, descriptors] = notesBoot();
    const boot = withWidgets(KEEL_BOOT.one, [
      { kind: 'list', func: PROBLEM_LIST, limit: 5, aside: true },
      { kind: 'props', func: 'demo.notes' },
      { kind: 'props', func: ABOUT },
    ]);
    const mock = client(boot, [...descriptors, descriptor(PROBLEM_LIST)], {
      [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
      'demo.notes': okEnvelope({ notes: ['Added things'] }),
      [PROBLEM_LIST]: pageEnvelope([]),
      'keel.account.options': okEnvelope({ data: [], more: false }),
    });
    const element = html(await render(boot, mock));
    const column = (id: string) =>
      [...element.querySelectorAll(`phx-widget-grid[data-column="${id}"] phx-widget-card`)].map(
        (card) => card.getAttribute('data-widget-func'),
      );
    expect(column('main')).toEqual(['demo.notes', ABOUT]);
    expect(column('aside')).toEqual([PROBLEM_LIST]);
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
      {
        [ABOUT]: okEnvelope({ version: '0.6.0', channel: 'stable' }),
        [ACCOUNTS_WIDGET]: okEnvelope({ value: 2, unit: 'count' }),
        [PROBLEM_LIST]: pageEnvelope([]),
        'keel.account.options': okEnvelope({ data: [], more: false }),
        [PREF_SET]: okEnvelope({ key: 'dashboard.layout', value: {} }),
      },
    );
    const harness = await render(boot, mock);
    const element = html(harness);
    expect(cardFuncs(element)).toEqual([ABOUT, PROBLEM_LIST]);
    expect(element.querySelector('keel-home')?.getAttribute('data-order')).toBe(
      `${ABOUT} ${PROBLEM_LIST}`,
    );
    expect(mock.callsOf(ACCOUNTS_WIDGET)).toHaveLength(0);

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
