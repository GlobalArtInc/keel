import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { BreakpointObserver } from '@angular/cdk/layout';
import { ApplicationRef, type Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import { OPTIONS_LIMIT } from '@globalart/keel/forms';
import type {
  Action,
  Boot,
  Choices,
  Descriptor,
  Envelope,
  Event as KeelEvent,
  Notice,
} from '@globalart/keel/meta';
import {
  INVALIDATE_DEBOUNCE_MS,
  KEEL_SCREEN_DEPTH,
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelListComponent,
  KeelNavigation,
  maskMatches,
  scopeOf,
  searchOf,
  hiddenToFit,
  toColumn,
  usableZone,
  type KeelWorkspaceHost,
  type Row,
  type WorkspaceListState,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import {
  PhxTabsService,
  PhxToastService,
  providePhoenixIcons,
  type PhxColumn,
} from '@globalart/phoenix-ui';
import { EMPTY, Subject, of } from 'rxjs';
import { KeelFollowedActions } from './action/arrival';
import { PREF_GET, PREF_SET, columnsKeyOf } from './list/order';
import { RELATIVE_TICK_MS } from './list/relative';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const LIST = load<Descriptor>('descriptor-dns-zone-list.json');
const BOOT = load<Boot>('boot.json');
const EVENT = load<KeelEvent>('event.json');
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

const ZONES: Row[] = [
  { id: 'z1', name: 'a.org', records: 3, status: 'active', dnssec: true, account: 'acme' },
  { id: 'z2', name: 'b.org', records: 5, status: 'suspended', dnssec: false, account: 'acme' },
];

const ACCOUNTS: Choices = {
  data: [
    { value: 'acme', label: 'ACME Ltd' },
    { value: 'globe', label: 'Globe Inc' },
  ],
  more: false,
};

const MESSAGES = {
  dns: {
    zone: {
      list: { title: 'Zones' },
      empty: 'No zones yet',
      anyStatus: 'any',
      column: {
        name: 'Name',
        records: 'Records',
        status: 'Status',
        dnssec: 'DNSSEC',
        account: 'Account',
      },
      status: { active: 'Active', suspended: 'Suspended' },
      action: {
        create: 'New zone',
        edit: 'Edit',
        records: 'Records',
        suspend: 'Suspend',
        delete: 'Delete',
        remove: 'Remove',
        export: 'Export',
        run: 'Run',
        check: 'Check',
      },
      done: { check: 'Checked: {count}' },
    },
  },
  keel: {
    action: { create: 'New', delete: 'Delete', refresh: 'Refresh', export: 'Export' },
    confirm: {
      one: 'Continue with {action}?',
      many: 'Continue with {action} for {count} items?',
      count: 'Type {count} to confirm',
    },
    error: {
      forbidden: 'You are not allowed to do this',
      request: '{message} (request {id})',
      unavailable: 'Temporarily unavailable',
    },
    export: { format: { csv: 'CSV', json: 'JSON' } },
    list: {
      copyLink: 'Copy link',
      linkCopied: 'Link copied',
      linkFailed: 'The link could not be copied',
    },
    value: { true: 'Yes', false: 'No' },
  },
};

function source(): QuietEventSource {
  const last = QuietEventSource.last();
  if (last === null) {
    throw new Error('no event source was opened');
  }
  return last;
}

function audited(): Promise<void> {
  return new Promise((done) => setTimeout(done, INVALIDATE_DEBOUNCE_MS + 50));
}

function ok(data: unknown, requestId = 'req-ok'): Envelope {
  return { ok: true, data, meta: { requestId } };
}

function page(rows: readonly Row[], totals: Record<string, unknown> | null = null): Envelope {
  return ok({ data: rows, total: rows.length, totals });
}

const PREFS: Descriptor[] = [PREF_GET, PREF_SET].map((name) => ({
  ...LIST,
  name,
  module: 'settings',
  kind: name === PREF_GET ? 'get' : 'form',
  mode: name === PREF_GET ? 'read' : 'write',
  key: null,
  ui: null,
}));

function prefClient(stored: unknown): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [LIST, ...PREFS],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      'dns.zone.list': page(ZONES, { records: 8 }),
      'keel.account.options': ok(ACCOUNTS),
      [PREF_GET]: ok({ key: columnsKeyOf(LIST.name), value: stored }),
      [PREF_SET]: ok({ key: columnsKeyOf(LIST.name) }),
    },
  });
}

function client(fixtures: { descriptors?: Descriptor[] } = {}): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: fixtures.descriptors ?? [LIST],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      'dns.zone.list': page(ZONES, { records: 8 }),
      'keel.account.options': ok(ACCOUNTS),
    },
  });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

interface SavedList {
  tab: string;
  func: string;
  state: WorkspaceListState;
}

interface FakeWorkspace {
  host: KeelWorkspaceHost;
  saves: SavedList[];
  refreshed: Subject<void>;
}

function fakeWorkspace(
  tab: string | null,
  lists: Record<string, WorkspaceListState> = {},
): FakeWorkspace {
  const saves: SavedList[] = [];
  const refreshed = new Subject<void>();
  const host: KeelWorkspaceHost = {
    activeId: () => tab,
    expectChild: () => undefined,
    retitle: () => undefined,
    leaveChild: () => false,
    canLeave: () => false,
    refreshes: refreshed.asObservable(),
    listState: (tabId, func) => lists[`${tabId}|${func}`] ?? null,
    saveListState: (tabId, func, state) => {
      saves.push({ tab: tabId, func, state });
      lists[`${tabId}|${func}`] = state;
    },
  };
  return { host, saves, refreshed };
}

function rootOf(workspace: FakeWorkspace, depth = 0): Provider[] {
  return [
    { provide: KEEL_SCREEN_DEPTH, useValue: depth },
    { provide: KEEL_WORKSPACE, useValue: workspace.host },
  ];
}

function longList(): KeelMockClient {
  return client().answer('dns.zone.list', ok({ data: ZONES, total: 60, totals: null }));
}

const SAVED: WorkspaceListState = {
  search: 'b.org',
  sort: { key: 'name', dir: 'asc' },
  filters: [{ key: 'status', value: 'active' }],
  page: 2,
};

function workspaceOf(): KeelWorkspaceHost {
  return {
    activeId: () => null,
    expectChild: () => undefined,
    retitle: () => undefined,
    leaveChild: () => false,
    canLeave: () => false,
    refreshes: EMPTY,
    listState: () => null,
    saveListState: () => undefined,
  };
}

async function render(
  mock: KeelMockClient,
  descriptor: Descriptor = LIST,
  params?: Record<string, unknown>,
  extra: Provider[] = [],
): Promise<ComponentFixture<KeelListComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      ...extra,
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  if (params !== undefined) {
    fixture.componentRef.setInput('params', params);
  }
  fixture.detectChanges();
  await settle(fixture);
  return fixture;
}

function refresh(fixture: ComponentFixture<unknown>): void {
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

function overlay(selector: string): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(`.cdk-overlay-container ${selector}`)];
}

function rows(element: HTMLElement): HTMLElement[] {
  return [...element.querySelectorAll<HTMLElement>('.body .row')];
}

function openRow(row: HTMLElement): void {
  row.click();
  row.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
}

function texts(nodes: Iterable<Element>): string[] {
  return [...nodes].map((node) => node.textContent?.trim() ?? '');
}

function must<T extends Element>(node: T | null | undefined, what: string): T {
  if (node === null || node === undefined) {
    throw new Error(`no ${what}`);
  }
  return node;
}

function withoutEdit(descriptor: Descriptor): Descriptor {
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  return {
    ...descriptor,
    ui: {
      ...ui,
      columns: (ui.columns ?? []).map((column) =>
        column.key === 'dnssec' ? { ...column, edit: null } : column,
      ),
    },
  };
}

const NOTHING_SELECTED = ['create:on', 'edit:off', 'records:off', 'suspend:off', 'delete:off'];

function pill(element: HTMLElement): HTMLButtonElement[] {
  return [
    ...must(element.querySelector('phx-toolbar'), 'toolbar').querySelectorAll<HTMLButtonElement>(
      'button[data-action]',
    ),
  ];
}

function availability(element: HTMLElement): string[] {
  return pill(element).map(
    (button) => `${button.getAttribute('data-action')}:${button.disabled ? 'off' : 'on'}`,
  );
}

function recordsHiddenWhenSuspended(descriptor: Descriptor): Descriptor {
  const ui = descriptor.ui;
  const suspend = (ui?.actions ?? []).find((action) => action.id === 'suspend');
  if (!ui || suspend === undefined) {
    throw new Error('the descriptor has no suspend action');
  }
  return {
    ...descriptor,
    ui: {
      ...ui,
      actions: (ui.actions ?? []).map((action) =>
        action.id === 'records' ? { ...action, hidden_if: suspend.hidden_if } : action,
      ),
    },
  };
}

function removal(id: string, func: string, name: string): Action {
  return {
    id,
    role: 'button',
    function: func,
    params: { id: '$id' },
    hidden_if: { ne: ['name', name] },
  };
}

function withTwoRemovals(descriptor: Descriptor): Descriptor {
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  return {
    ...descriptor,
    ui: {
      ...ui,
      actions: [
        removal('remove', 'dns.alpha.remove', 'a.org'),
        { ...removal('remove_2', 'dns.beta.remove', 'b.org'), label: 'dns.zone.action.remove' },
      ],
      row_actions: ['remove', 'remove_2'],
    },
  };
}

describe('the list renderer', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  it('the header of a root list is never attached to the tab bar', async () => {
    const fixture = await render(client(), LIST, undefined, [
      { provide: KEEL_SCREEN_DEPTH, useValue: 0 },
      { provide: KEEL_WORKSPACE, useValue: workspaceOf() },
    ]);
    const header: HTMLElement = fixture.nativeElement.querySelector('phx-page-header');
    expect(header.classList.contains('attached')).toBe(false);
  });

  it('a root list opened from another screen shows the back arrow and the arrow leaves to the parent', async () => {
    let left = 0;
    const host = {
      ...workspaceOf(),
      canLeave: () => true,
      leaveChild: () => {
        left += 1;
        return true;
      },
    };
    const fixture = await render(client(), LIST, undefined, [
      { provide: KEEL_SCREEN_DEPTH, useValue: 0 },
      { provide: KEEL_WORKSPACE, useValue: host },
    ]);
    const header: HTMLElement = fixture.nativeElement.querySelector('phx-page-header');
    const arrow = header.querySelector<HTMLButtonElement>('button.leading');
    expect(arrow).not.toBeNull();
    arrow?.click();
    expect(left).toBe(1);
  });

  it('a root list that opens no parent has no back arrow', async () => {
    const fixture = await render(client(), LIST, undefined, [
      { provide: KEEL_SCREEN_DEPTH, useValue: 0 },
      { provide: KEEL_WORKSPACE, useValue: workspaceOf() },
    ]);
    const header: HTMLElement = fixture.nativeElement.querySelector('phx-page-header');
    expect(header.querySelector('button.leading')).toBeNull();
  });

  it('a list nested under a screen has no back arrow even when its tab has a parent', async () => {
    const fixture = await render(client(), LIST, undefined, [
      { provide: KEEL_SCREEN_DEPTH, useValue: 1 },
      { provide: KEEL_WORKSPACE, useValue: { ...workspaceOf(), canLeave: () => true } },
    ]);
    const header: HTMLElement = fixture.nativeElement.querySelector('phx-page-header');
    expect(header.querySelector('button.leading')).toBeNull();
  });

  it('a root list takes the search, sort, filters and page of its tab from the first fetch on', async () => {
    const mock = longList();
    const fixture = await render(
      mock,
      LIST,
      undefined,
      rootOf(fakeWorkspace('tab-1', { 'tab-1|dns.zone.list': SAVED })),
    );
    await settle(fixture);
    const list = fixture.componentInstance;
    expect(list.tableSearch()).toBe('b.org');
    expect(list.tableSort()).toEqual({ key: 'name', dir: 'asc' });
    expect(list.tableFilters()).toEqual([{ key: 'status', value: 'active' }]);
    expect(mock.callsOf('dns.zone.list')[0]?.params).toMatchObject({ page: 1, search: 'b.org' });
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toMatchObject({
      page: 2,
      search: 'b.org',
    });
  });

  it('a page number typed by hand asks for that page once and with numbers', async () => {
    const mock = longList();
    const fixture = await render(mock);
    await settle(fixture);
    const input = must(
      (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
        'phx-pagination input',
      ),
      'page number',
    );

    input.value = '3';
    for (const type of ['input', 'change', 'blur']) {
      input.dispatchEvent(new Event(type, { bubbles: type !== 'blur' }));
      fixture.detectChanges();
    }
    await settle(fixture);

    expect(mock.callsOf('dns.zone.list').map((call) => call.params)).toEqual([
      { page: 1, pageSize: 25 },
      { page: 3, pageSize: 25 },
    ]);
  });

  it('a saved sort or filter by a column that is gone stays out of the request', async () => {
    const mock = longList();
    const stale: WorkspaceListState = {
      search: '',
      sort: { key: 'updatedAt', dir: 'desc' },
      filters: [{ key: 'updatedAt', value: 'today' }],
      page: 1,
    };
    const fixture = await render(
      mock,
      LIST,
      undefined,
      rootOf(fakeWorkspace('tab-1', { 'tab-1|dns.zone.list': stale })),
    );
    await settle(fixture);
    expect(fixture.componentInstance.tableSort()).toBeNull();
    expect(fixture.componentInstance.tableFilters()).toEqual([]);
    expect(mock.callsOf('dns.zone.list').map((call) => call.params)).toEqual([
      { page: 1, pageSize: 25 },
    ]);
  });

  it('a click on a row selects it and a double click opens it', async () => {
    const fixture = await render(client());
    const element: HTMLElement = fixture.nativeElement;

    rows(element)[1].click();
    await settle(fixture);
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z2']));
    expect(TestBed.inject(Router).url).toBe('/');

    openRow(rows(element)[0]);
    await settle(fixture);
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z1']));
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.edit?id=z1');
  });

  it('a search screen parameter wins and the saved sort, filters and page stay out', async () => {
    const mock = longList();
    const fixture = await render(
      mock,
      LIST,
      { search: 'a.org' },
      rootOf(fakeWorkspace('tab-1', { 'tab-1|dns.zone.list': SAVED })),
    );
    await settle(fixture);
    const list = fixture.componentInstance;
    expect(list.tableSearch()).toBe('a.org');
    expect(list.tableSort()).toBeNull();
    expect(list.tableFilters()).toEqual([]);
    expect(mock.callsOf('dns.zone.list').map((call) => call.params)).toEqual([
      { page: 1, pageSize: 25, search: 'a.org' },
    ]);
  });

  it('a change of search, sort or page is kept in the state of the tab', async () => {
    const workspace = fakeWorkspace('tab-1');
    const fixture = await render(longList(), LIST, undefined, rootOf(workspace));
    fixture.componentInstance['searchTable']('b.org');
    await settle(fixture);
    expect(workspace.saves.at(-1)).toEqual({
      tab: 'tab-1',
      func: 'dns.zone.list',
      state: { search: 'b.org', sort: null, filters: [], page: 1 },
    });
    fixture.componentInstance['sortTable']([{ key: 'name', dir: 'desc' }]);
    await settle(fixture);
    fixture.componentInstance['table']()?.goTo(2);
    await settle(fixture);
    expect(workspace.saves.at(-1)).toEqual({
      tab: 'tab-1',
      func: 'dns.zone.list',
      state: { search: 'b.org', sort: { key: 'name', dir: 'desc' }, filters: [], page: 2 },
    });
  });

  it('a list remembered apart for each kind starts another one afresh and brings one back', async () => {
    const workspace = fakeWorkspace('tab-1');
    workspace.host.listName = (func, params) => `${func}:${String(params['kind'])}`;
    const mock = longList();
    const fixture = await render(mock, LIST, { kind: 'a', cluster: 'c1' }, rootOf(workspace));
    const list = fixture.componentInstance;
    const show = async (kind: string, cluster: string): Promise<void> => {
      fixture.componentRef.setInput('params', { kind, cluster });
      await settle(fixture);
      await settle(fixture);
    };
    const chosen = { key: 'status', value: 'active' };
    list['searchTable']('b.org');
    list['choose'](chosen.key, chosen.value);
    await settle(fixture);
    list['table']()?.goTo(2);
    await settle(fixture);

    await show('b', 'c1');
    expect([list.tableSearch(), list.tableFilters()]).toEqual(['', []]);
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).not.toHaveProperty('search');
    expect(workspace.saves.at(-1)).toEqual({
      tab: 'tab-1',
      func: 'dns.zone.list:b',
      state: { search: '', sort: null, filters: [], page: 1 },
    });

    await show('a', 'c1');
    expect([list.tableSearch(), list.tableFilters()]).toEqual(['b.org', [chosen]]);
    expect(list['table']()?.page()).toBe(2);

    await show('a', 'c2');
    expect([list.tableSearch(), list.tableFilters()]).toEqual(['b.org', [chosen]]);
  });

  it('a refresh of the workspace refetches a root list', async () => {
    const workspace = fakeWorkspace('tab-1');
    const mock = client();
    const fixture = await render(mock, LIST, undefined, rootOf(workspace));
    const before = mock.callsOf('dns.zone.list').length;
    workspace.refreshed.next();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(before + 1);
  });

  it('a list nested under a screen neither restores nor saves the state of the tab', async () => {
    const workspace = fakeWorkspace('tab-1', { 'tab-1|dns.zone.list': SAVED });
    const fixture = await render(longList(), LIST, undefined, rootOf(workspace, 1));
    await settle(fixture);
    expect(fixture.componentInstance.tableSearch()).toBe('');
    fixture.componentInstance['searchTable']('x');
    await settle(fixture);
    expect(workspace.saves).toEqual([]);
  });

  it('the reset chip clears every column filter and refetches without them', async () => {
    const mock = client();
    const fixture = await render(
      mock,
      LIST,
      undefined,
      rootOf(
        fakeWorkspace('tab-1', {
          'tab-1|dns.zone.list': { ...SAVED, search: '', sort: null, page: 1 },
        }),
      ),
    );
    const element: HTMLElement = fixture.nativeElement;
    expect(fixture.componentInstance.chips().map((chip) => chip.key)).toEqual(['status']);
    must(element.querySelector<HTMLButtonElement>('.main_reset'), 'reset chip').click();
    await settle(fixture);
    expect(fixture.componentInstance.tableFilters()).toEqual([]);
    expect(element.querySelector('phx-filter-chip-list')).toBeNull();
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toEqual({ page: 1, pageSize: 25 });
  });

  it('the close button of a chip removes its column filter and the table fetches without it', async () => {
    const mock = client();
    const filters = [
      { key: 'status', value: 'active' },
      { key: 'account', value: 'acme' },
    ];
    const fixture = await render(
      mock,
      LIST,
      undefined,
      rootOf(
        fakeWorkspace('tab-1', {
          'tab-1|dns.zone.list': { ...SAVED, search: '', sort: null, page: 1, filters },
        }),
      ),
    );
    const element: HTMLElement = fixture.nativeElement;
    const chip = must(
      [...element.querySelectorAll<HTMLElement>('phx-filter-chip')].find((node) =>
        node.textContent?.includes('Status'),
      ),
      'status chip',
    );
    must(chip.querySelector<HTMLButtonElement>('.remove'), 'remove button').click();
    await settle(fixture);
    expect(fixture.componentInstance.tableFilters()).toEqual([{ key: 'account', value: 'acme' }]);
    expect(fixture.componentInstance.chips().map((item) => item.key)).toEqual(['account']);
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toMatchObject({
      page: 1,
      pageSize: 25,
      filters: [{ key: 'account', value: 'acme' }],
    });
  });

  it('the list renderer builds the table from the descriptor', async () => {
    const mock = client();
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const list = fixture.componentInstance;

    expect(element.getAttribute('data-list')).toBe('dns.zone.list');
    expect(element.querySelector('phx-page-header .title__text')?.textContent).toBe('Zones');
    expect(availability(element)).toEqual(NOTHING_SELECTED);
    expect(mock.calls.map((call) => [call.func, call.params])).toEqual([
      ['keel.account.options', { limit: OPTIONS_LIMIT }],
      ['dns.zone.list', { page: 1, pageSize: 25 }],
      ['keel.account.options', { values: ['acme'] }],
    ]);

    expect(list.columns().map((column) => column.type)).toEqual([
      'link',
      'number',
      'status',
      'toggle',
      'text',
    ]);
    expect(list.columns().map((column) => [column.key, column.label])).toEqual([
      ['name', 'Name'],
      ['records', 'Records'],
      ['status', 'Status'],
      ['dnssec', 'DNSSEC'],
      ['account', 'Account'],
    ]);
    expect(
      list.columns().map((column) => [column.sortable ?? false, column.primary ?? false]),
    ).toEqual([
      [true, true],
      [true, false],
      [false, false],
      [false, false],
      [false, false],
    ]);
    expect(texts(element.querySelectorAll('.row_header [data-column] .sort'))).toEqual([
      'Name',
      'Records',
      'Status',
      'DNSSEC',
      'Account',
    ]);
    expect(element.querySelector('phx-searchbar')).not.toBeNull();

    expect(rows(element)).toHaveLength(2);
    expect(texts(element.querySelectorAll('.body .row [data-column="name"] a.link'))).toEqual([
      'a.org',
      'b.org',
    ]);
    expect(texts(element.querySelectorAll('.body .row [data-column="records"] .value'))).toEqual([
      '3',
      '5',
    ]);
    expect(texts(element.querySelectorAll('.body .row [data-column="status"] .value'))).toEqual([
      'Active',
      'Suspended',
    ]);
    expect(
      [...element.querySelectorAll('.body .row [data-column="status"] .status__dot')].map(
        (dot) => dot.className,
      ),
    ).toEqual(['status__dot status__dot_success', 'status__dot status__dot_warning']);
    expect(
      [
        ...element.querySelectorAll<HTMLInputElement>('.body .row [data-column="dnssec"] input'),
      ].map((input) => [input.checked, input.disabled]),
    ).toEqual([
      [true, false],
      [false, false],
    ]);
    expect(element.querySelector('[data-total="records"]')?.textContent).toBe('Records: 8');

    const status = list.columns()[2];
    expect(status.filterable).toBe(true);
    expect(status.filterOptions).toEqual([
      { value: 'active', label: 'Active' },
      { value: 'suspended', label: 'Suspended' },
    ]);
    const account = list.columns()[4];
    expect(account.filterable).toBe(true);
    expect(account.filterOptions).toEqual([
      { value: 'acme', label: 'ACME Ltd' },
      { value: 'globe', label: 'Globe Inc' },
    ]);
    expect(list.columns()[1].filterable).toBeUndefined();

    must(
      element.querySelector<HTMLButtonElement>('[data-column="status"] .cell_filter'),
      'status filter button',
    ).click();
    refresh(fixture);
    expect(texts(overlay('phx-column-filter phx-checkbox'))).toEqual(['Active', 'Suspended']);
    must(overlay('phx-column-filter phx-checkbox input')[1], 'suspended checkbox').click();
    refresh(fixture);
    must(overlay('phx-column-filter button[type="submit"]')[0], 'apply button').click();
    await settle(fixture);
    const filtered = mock.callsOf('dns.zone.list').at(-1);
    expect(filtered?.params).toEqual({
      page: 1,
      pageSize: 25,
      filters: [{ key: 'status', value: ['suspended'] }],
    });
  });

  it('a link column opens the target screen as an object tab and a toggle with edit calls its function', async () => {
    const mock = client().answer('dns.zone.update', ok({ id: 'z1', dnssec: false }));
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const tabs = TestBed.inject(PhxTabsService);
    const router = TestBed.inject(Router);

    must(
      element.querySelector<HTMLAnchorElement>('.body .row [data-column="name"] a'),
      'link',
    ).click();
    await settle(fixture);
    expect(router.url).toBe('/f/dns.zone.edit?id=z1');
    expect(tabs.tabs()).toEqual([
      {
        id: '/f/dns.zone.edit?id=z1',
        label: 'a.org',
        data: { func: 'dns.zone.edit', params: { id: 'z1' } },
      },
    ]);
    expect(tabs.activeId()).toBe('/f/dns.zone.edit?id=z1');

    const listed = mock.callsOf('dns.zone.list').length;
    must(
      element.querySelector<HTMLInputElement>('.body .row [data-column="dnssec"] input'),
      'dnssec toggle',
    ).click();
    await settle(fixture);
    const update = mock.callsOf('dns.zone.update');
    expect(update).toHaveLength(1);
    expect(update[0].params).toEqual({ id: 'z1', dnssec: false });
    expect(update[0].options.idempotencyKey).toMatch(UUID);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 1);
    expect(TestBed.inject(PhxToastService).toasts()).toHaveLength(0);
  });

  it('a toggle without edit is read-only', async () => {
    const mock = client();
    const fixture = await render(mock, withoutEdit(LIST));
    const element: HTMLElement = fixture.nativeElement;
    expect(fixture.componentInstance.readonlyToggles()).toEqual([
      { key: 'dnssec', label: 'DNSSEC' },
    ]);
    const toggles = [
      ...element.querySelectorAll<HTMLInputElement>('.body .row [data-column="dnssec"] input'),
    ];
    expect(toggles.map((input) => [input.checked, input.disabled])).toEqual([
      [true, true],
      [false, true],
    ]);
    toggles[0].click();
    await settle(fixture);
    expect(mock.calls.map((call) => call.func)).toEqual([
      'keel.account.options',
      'dns.zone.list',
      'keel.account.options',
    ]);
  });

  it('row actions follow row_actions and hidden_if', async () => {
    const mock = client();
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const list = fixture.componentInstance;

    expect(list.rowActions().map((action) => action.id)).toEqual([
      'edit',
      'records',
      'suspend',
      'delete',
    ]);
    const suspend = list.rowActions()[2];
    expect(suspend.hidden?.(ZONES[0])).toBe(false);
    expect(suspend.hidden?.(ZONES[1])).toBe(true);

    must(rows(element)[1].querySelector<HTMLButtonElement>('.kebab'), 'kebab').click();
    refresh(fixture);
    expect(texts(overlay('phx-dropdown-item'))).toEqual(['Edit', 'Records', 'Delete']);
    must(overlay('phx-dropdown-item')[1], 'records item').click();
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.record.list?zone_id=z2');
    expect(TestBed.inject(PhxTabsService).tabs()).toEqual([]);

    must(rows(element)[0].querySelector<HTMLButtonElement>('.kebab'), 'kebab').click();
    refresh(fixture);
    expect(texts(overlay('phx-dropdown-item'))).toEqual(['Edit', 'Records', 'Suspend', 'Delete']);
    must(overlay('phx-dropdown-item')[2], 'suspend item').click();
    refresh(fixture);
    expect(overlay('phx-confirm')).toHaveLength(1);
    expect(overlay('phx-confirm .title')[0].textContent).toBe('Suspend');
    must(overlay('phx-confirm .buttons button')[1], 'cancel').click();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.suspend')).toHaveLength(0);

    openRow(rows(element)[0]);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.edit?id=z1');
  });

  it('the toolbar pill enables the selection actions by the number of selected rows', async () => {
    const fixture = await render(client());
    const element: HTMLElement = fixture.nativeElement;

    expect(fixture.componentInstance.selectable()).toBe(true);
    expect(availability(element)).toEqual(NOTHING_SELECTED);

    must(
      rows(element)[0].querySelector<HTMLInputElement>('.cell_check input'),
      'first row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toEqual([
      'create:on',
      'edit:on',
      'records:on',
      'suspend:on',
      'delete:on',
    ]);

    must(
      rows(element)[1].querySelector<HTMLInputElement>('.cell_check input'),
      'second row',
    ).click();
    fixture.detectChanges();
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z1', 'z2']));
    expect(availability(element)).toEqual([
      'create:on',
      'edit:off',
      'records:off',
      'suspend:off',
      'delete:on',
    ]);

    must(
      rows(element)[0].querySelector<HTMLInputElement>('.cell_check input'),
      'first row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toContain('suspend:off');
  });

  it('selection actions of one label are one button that runs the one the selected row offers', async () => {
    const descriptor = withTwoRemovals(LIST);
    const mock = client({ descriptors: [descriptor] })
      .answer('dns.alpha.remove', ok({}))
      .answer('dns.beta.remove', ok({}));
    const fixture = await render(mock, descriptor);
    const element: HTMLElement = fixture.nativeElement;

    expect(availability(element)).toEqual(['remove:off']);

    must(
      rows(element)[1].querySelector<HTMLInputElement>('.cell_check input'),
      'second row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toEqual(['remove_2:on']);
    expect(texts(pill(element))).toEqual(['Remove']);

    const first = () =>
      must(rows(element)[0].querySelector<HTMLInputElement>('.cell_check input'), 'first row');
    first().click();
    fixture.detectChanges();
    expect(availability(element)).toEqual(['remove:off']);
    first().click();
    fixture.detectChanges();

    pill(element)[0].click();
    await settle(fixture);
    expect(mock.callsOf('dns.beta.remove').map((call) => call.params)).toEqual([{ id: 'z2' }]);
    expect(mock.callsOf('dns.alpha.remove')).toEqual([]);
  });

  it('the button over a selection follows the state a reload brings to the selected row', async () => {
    const descriptor = withTwoRemovals(LIST);
    const mock = client({ descriptors: [descriptor] });
    const fixture = await render(mock, descriptor);
    const element: HTMLElement = fixture.nativeElement;

    must(
      rows(element)[1].querySelector<HTMLInputElement>('.cell_check input'),
      'second row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toEqual(['remove_2:on']);

    mock.answer('dns.zone.list', page([ZONES[0], { ...ZONES[1], name: 'a.org' }]));
    fixture.componentInstance.refresh();
    await settle(fixture);
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z2']));
    expect(availability(element)).toEqual(['remove:on']);
  });

  it('a sort chosen in the header sorts the fetch', async () => {
    const mock = client();
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;

    must(
      element.querySelector<HTMLButtonElement>('phx-sort-button button.button'),
      'sort button',
    ).click();
    await settle(fixture);
    refresh(fixture);
    must(overlay('.row__toggle')[0], 'name row').click();
    await settle(fixture);
    expect(fixture.componentInstance.tableSort()).toEqual({ key: 'name', dir: 'asc' });
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toEqual({
      page: 1,
      pageSize: 25,
      sort: { key: 'name', dir: 'asc' },
    });
  });

  it('a single action is off while the selected row hides it', async () => {
    const fixture = await render(
      client({ descriptors: [recordsHiddenWhenSuspended(LIST)] }),
      recordsHiddenWhenSuspended(LIST),
    );
    const element: HTMLElement = fixture.nativeElement;

    must(
      rows(element)[1].querySelector<HTMLInputElement>('.cell_check input'),
      'second row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toContain('records:off');

    must(
      rows(element)[1].querySelector<HTMLInputElement>('.cell_check input'),
      'second row',
    ).click();
    must(
      rows(element)[0].querySelector<HTMLInputElement>('.cell_check input'),
      'first row',
    ).click();
    fixture.detectChanges();
    expect(availability(element)).toContain('records:on');
  });

  it('a delete from the toolbar pill hands the selected rows to the runner and reloads', async () => {
    const mock = client().answer('dns.zone.delete', ok({ deleted: 2 }));
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const runner = TestBed.inject(KeelActionRunner);
    const run = jest.spyOn(runner, 'run');

    for (const row of rows(element)) {
      must(row.querySelector<HTMLInputElement>('.cell_check input'), 'row checkbox').click();
    }
    fixture.detectChanges();
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z1', 'z2']));

    const listed = mock.callsOf('dns.zone.list').length;
    must(
      pill(element).find((button) => button.getAttribute('data-action') === 'delete'),
      'delete button',
    ).click();
    refresh(fixture);
    expect(run).toHaveBeenCalledTimes(1);
    expect(run.mock.calls[0][0]).toEqual({
      descriptor: LIST,
      action: LIST.ui?.actions?.find((action) => action.id === 'delete'),
      rows: ZONES,
      screen: {},
    });
    await settle(fixture);
    expect(texts(overlay('phx-confirm .item'))).toEqual(['a.org', 'b.org']);
    const input = must(overlay('phx-confirm phx-input input')[0] as HTMLInputElement, 'count');
    input.value = '2';
    input.dispatchEvent(new Event('input'));
    refresh(fixture);
    must(overlay('phx-confirm .buttons button')[0], 'confirm').click();
    await settle(fixture);
    await settle(fixture);

    const deleted = mock.callsOf('dns.zone.delete');
    expect(deleted).toHaveLength(1);
    expect(deleted[0].params).toEqual({ ids: ['z1', 'z2'] });
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 1);
    expect(fixture.componentInstance.selection().size).toBe(0);
    expect(availability(element)).toEqual(NOTHING_SELECTED);
  });

  it('a burst of data.invalidate frames matching invalidate_on refetches the table once', async () => {
    const mock = client();
    const fixture = await render(mock);
    TestBed.inject(KeelEvents).subscribe();
    const stream = source();
    stream.open();
    const listed = mock.callsOf('dns.zone.list').length;

    for (let seq = 1; seq <= 5; seq += 1) {
      stream.emit('data.invalidate', { ...EVENT, seq, type: 'dns.zone.updated' }, String(seq));
    }
    stream.emit('data.invalidate', { ...EVENT, seq: 6, type: 'dns.record.created' }, '6');
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed);

    await audited();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 1);
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toEqual({ page: 1, pageSize: 25 });
    expect(TestBed.inject(KeelEvents).state().lastEventId).toBe('6');

    stream.emit('data.invalidate', EVENT, String(EVENT.seq));
    await audited();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 2);
  });

  it('a compact list handed its page and labels sends nothing and asks its owner for new data', async () => {
    const base = withFunctionActions(LIST);
    const descriptor: Descriptor = {
      ...base,
      ui: {
        ...base.ui!,
        actions: [{ id: 'check', role: 'button', function: 'dns.zone.check' }],
        row_actions: ['check'],
      },
    };
    const mock = client({ descriptors: [descriptor] }).answer('dns.zone.check', ok({ done: true }));
    const described = jest.spyOn(mock, 'descriptor');
    const indexed = jest.spyOn(mock, 'descriptors');
    TestBed.configureTestingModule({
      imports: [KeelListComponent],
      providers: [
        providePhoenixIcons(),
        provideRouter([]),
        { provide: KeelClient, useValue: mock },
        {
          provide: KEEL_EVENT_SOURCE,
          useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
        },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    const fixture = TestBed.createComponent(KeelListComponent);
    const stale = jest.fn();
    fixture.componentInstance.compactStale.subscribe(stale);
    fixture.componentRef.setInput('descriptor', descriptor);
    fixture.componentRef.setInput('compact', 5);
    fixture.componentRef.setInput('compactData', {
      page: { data: ZONES, total: 2 },
      labels: { 'keel.account.options': ACCOUNTS.data },
    });
    await settle(fixture);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelectorAll('tbody tr')).toHaveLength(2);
    expect(element.textContent).toContain('ACME Ltd');
    expect(mock.calls).toEqual([]);
    expect(described).not.toHaveBeenCalled();
    expect(indexed).not.toHaveBeenCalled();

    TestBed.inject(KeelEvents).subscribe();
    const stream = source();
    stream.open();
    stream.emit('data.invalidate', { ...EVENT, type: 'dns.zone.updated' }, '1');
    await audited();
    expect(stale).toHaveBeenCalledTimes(1);

    must(element.querySelector<HTMLButtonElement>('button[data-action="check"]'), 'check').click();
    await settle(fixture);
    expect(mock.calls.map((call) => call.func)).toEqual(['dns.zone.check']);
    expect(stale).toHaveBeenCalledTimes(2);

    fixture.componentRef.setInput('compactData', {
      page: { data: ZONES.slice(0, 1), total: 1 },
      labels: {},
    });
    await settle(fixture);
    expect(element.querySelectorAll('tbody tr')).toHaveLength(1);
  });

  it('the end of a task refetches the list whose actions name its function, and no other', async () => {
    const descriptor: Descriptor = { ...LIST, ui: { ...LIST.ui!, invalidate_on: [] } };
    const mock = client({ descriptors: [descriptor] });
    const fixture = await render(mock, descriptor);
    const followed = TestBed.inject(KeelFollowedActions);
    const listed = mock.callsOf('dns.zone.list').length;

    followed.finished('dns.zone.purge');
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed);

    followed.finished('dns.zone.delete');
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 1);
  });

  it('a frame outside the masks refetches nothing', async () => {
    const mock = client();
    const fixture = await render(mock);
    TestBed.inject(KeelEvents).subscribe();
    const stream = source();
    stream.open();
    const listed = mock.callsOf('dns.zone.list').length;

    stream.emit('data.invalidate', { ...EVENT, type: 'dns.record.created' }, '1');
    stream.emit('data.invalidate', { ...EVENT, type: 'dns' }, '2');
    stream.emit('data.invalidate', { ...EVENT, type: 'dns.zones.created' }, '3');
    stream.emit('task.progress', { id: 't', function: 'dns.zone.import', state: 'done', done: 1 });
    stream.emit('notification', { id: 'n', key: 'k', level: 'info', createdAt: 'now' });
    await audited();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed);
    expect(TestBed.inject(KeelEvents).state().lastEventId).toBe('3');
  });

  it('the export action is hidden while keel.export is absent', async () => {
    const fixture = await render(client());
    const element: HTMLElement = fixture.nativeElement;
    expect(fixture.componentInstance.exportable()).toBe(false);
    expect(element.querySelector('[data-action="export"]')).toBeNull();
    TestBed.resetTestingModule();

    const exporter: Descriptor = {
      ...LIST,
      name: 'keel.export',
      module: 'keel',
      kind: 'action',
      mode: 'read',
      key: null,
      ui: null,
    };
    const again = await render(client({ descriptors: [LIST, exporter] }));
    await settle(again);
    expect(again.componentInstance.exportable()).toBe(true);
    must(
      (again.nativeElement as HTMLElement).querySelector<HTMLButtonElement>(
        'phx-page-header .actions > button',
      ),
      'more button',
    ).click();
    await settle(again);
    expect(texts(overlay('phx-dropdown-item'))).toEqual(['CSV', 'JSON', 'Refresh', 'Copy link']);
  });

  it('the round search button sends its text to the fetch after the debounce', async () => {
    const mock = client();
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;

    must(element.querySelector<HTMLButtonElement>('phx-searchbar button'), 'search button').click();
    await settle(fixture);
    const input = must(
      element.querySelector<HTMLInputElement>('phx-searchbar input'),
      'search input',
    );
    input.value = 'b.org';
    input.dispatchEvent(new Event('input'));
    await new Promise((done) => setTimeout(done, 350));
    await settle(fixture);
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toEqual({
      page: 1,
      pageSize: 25,
      search: 'b.org',
    });
  });

  it('a search screen parameter fills the search box and stays out of the scope', async () => {
    const mock = client();
    const fixture = await render(mock, LIST, { search: 'a.org', view: 'mine' });
    const element: HTMLElement = fixture.nativeElement;
    expect(fixture.componentInstance.scope()).toEqual({ view: 'mine' });
    expect(fixture.componentInstance.search()).toBe('a.org');
    expect(element.querySelector<HTMLInputElement>('phx-searchbar input')?.value).toBe('a.org');
    expect(mock.callsOf('dns.zone.list').map((call) => call.params)).toEqual([
      { page: 1, pageSize: 25, search: 'a.org', scope: { view: 'mine' } },
    ]);
    expect(mock.callsOf('keel.account.options').map((call) => call.params)).toEqual([
      { scope: { view: 'mine' }, limit: OPTIONS_LIMIT },
      { scope: { view: 'mine' }, values: ['acme'] },
    ]);
    expect(scopeOf({ search: 'x', id: 'z1' })).toEqual({ id: 'z1' });
    expect(searchOf({ search: ['a', 'b'] })).toBe('');

    fixture.componentRef.setInput('params', { search: 'b.org', view: 'mine' });
    await settle(fixture);
    expect(element.querySelector<HTMLInputElement>('phx-searchbar input')?.value).toBe('b.org');
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toEqual({
      page: 1,
      pageSize: 25,
      search: 'b.org',
      scope: { view: 'mine' },
    });
  });

  it('a pref written before hidden existed keeps its order and hides nothing', async () => {
    const mock = prefClient({ order: ['status', 'name'] });
    const fixture = await render(mock);
    const list = fixture.componentInstance;
    expect(list.order()).toEqual(['status', 'name']);
    expect(list.hiddenColumns()).toBeNull();
    expect(list.visibleColumns()).toEqual(['status', 'name']);
  });

  it('hiding a column writes the hidden keys next to the order and drops the column', async () => {
    const mock = prefClient({ order: ['status', 'name'] });
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    fixture.componentInstance['hideColumns'](['records']);
    await settle(fixture);
    expect(mock.callsOf(PREF_SET).map((call) => call.params)).toEqual([
      { key: 'columns.dns.zone.list', value: { order: ['status', 'name'], hidden: ['records'] } },
    ]);
    expect(element.querySelector('[role="columnheader"][data-column="records"]')).toBeNull();
  });
});

function uiOf(descriptor: Descriptor): NonNullable<Descriptor['ui']> {
  if (!descriptor.ui) {
    throw new Error('the descriptor has no ui');
  }
  return descriptor.ui;
}

function withFunctionActions(descriptor: Descriptor): Descriptor {
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const params = { source: '$screen.params.source_id' };
  return {
    ...descriptor,
    ui: {
      ...ui,
      row_actions: [],
      actions: [
        { id: 'run', role: 'new', function: 'dns.zone.run', params, confirm: true },
        { id: 'check', role: 'button', function: 'dns.zone.check', params },
      ],
    },
  };
}

describe('a function action of a list that takes a param of its screen', () => {
  beforeEach(() => QuietEventSource.reset());

  it('a toolbar button without a selected row fills the param and calls the function after the confirmation', async () => {
    const descriptor = withFunctionActions(LIST);
    const mock = client({ descriptors: [descriptor] })
      .answer('dns.zone.run', ok({ done: true }))
      .answer('dns.zone.check', ok({ done: true }));
    const fixture = await render(mock, descriptor, { source_id: 's1' });
    const element: HTMLElement = fixture.nativeElement;
    expect(availability(element)).toEqual(['run:on', 'check:on']);

    must(
      pill(element).find((button) => button.getAttribute('data-action') === 'run'),
      'run button',
    ).click();
    refresh(fixture);
    expect(mock.callsOf('dns.zone.run')).toHaveLength(0);
    must(overlay('phx-confirm .buttons button')[0], 'confirm').click();
    await settle(fixture);
    await settle(fixture);
    expect(mock.callsOf('dns.zone.run').map((call) => call.params)).toEqual([{ source: 's1' }]);

    must(
      pill(element).find((button) => button.getAttribute('data-action') === 'check'),
      'check button',
    ).click();
    await settle(fixture);
    expect(mock.callsOf('dns.zone.check').map((call) => call.params)).toEqual([{ source: 's1' }]);
  });

  it('a param the screen lacks disables the buttons and calls nothing', async () => {
    const descriptor = withFunctionActions(LIST);
    const mock = client({ descriptors: [descriptor] })
      .answer('dns.zone.run', ok({ done: true }))
      .answer('dns.zone.check', ok({ done: true }));
    for (const params of [{}, { source_id: null }, { source_id: '' }]) {
      const fixture = await render(mock, descriptor, params);
      const element: HTMLElement = fixture.nativeElement;
      expect(availability(element)).toEqual(['run:off', 'check:off']);
      for (const button of pill(element)) {
        button.click();
      }
      await settle(fixture);
      expect(overlay('phx-confirm')).toHaveLength(0);
      TestBed.resetTestingModule();
    }
    expect(mock.callsOf('dns.zone.run')).toHaveLength(0);
    expect(mock.callsOf('dns.zone.check')).toHaveLength(0);
  });
});

describe('what an action of a list says when it has run', () => {
  beforeEach(() => QuietEventSource.reset());

  async function press(id: string, data: unknown): Promise<{ said: unknown[]; warned: unknown[] }> {
    const descriptor = withFunctionActions(LIST);
    const noted: Descriptor = {
      ...LIST,
      name: 'dns.zone.check',
      result: {
        type: 'object',
        properties: {
          notes: { type: 'array', items: { type: 'string' }, 'x-ui': { notice: true } },
        },
      },
    };
    const mock = client({ descriptors: [descriptor, noted] })
      .answer('dns.zone.run', ok(data))
      .answer('dns.zone.check', ok(data));
    const fixture = await render(mock, descriptor, { source_id: 's1' });
    const toasts = TestBed.inject(PhxToastService);
    const success = jest.spyOn(toasts, 'success');
    const warning = jest.spyOn(toasts, 'warning');
    must(
      pill(fixture.nativeElement).find((button) => button.getAttribute('data-action') === id),
      `${id} button`,
    ).click();
    refresh(fixture);
    if (id === 'run') {
      must(overlay('phx-confirm .buttons button')[0], 'confirm').click();
    }
    await settle(fixture);
    await settle(fixture);
    expect(mock.callsOf(`dns.zone.${id}`)).toHaveLength(1);
    return {
      said: success.mock.calls.map((call) => call[0]),
      warned: warning.mock.calls.map((call) => call[0]),
    };
  }

  it('says the done text of the action filled with the members of the answer', async () => {
    expect(await press('check', { count: 0, notes: [] })).toEqual({
      said: ['Checked: 0'],
      warned: [],
    });
  });

  it('says nothing without the key or without a member the text names', async () => {
    expect(await press('run', { count: 2 })).toEqual({ said: [], warned: [] });
    TestBed.resetTestingModule();
    expect(await press('check', {})).toEqual({ said: [], warned: [] });
  });

  it('leaves the word to the notice of the answer', async () => {
    expect(await press('check', { count: 0, notes: ['Nothing was checked'] })).toEqual({
      said: [],
      warned: ['Nothing was checked'],
    });
  });
});

describe('the labels of remote columns', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  function labelled(
    answers: Envelope[],
    zones: Envelope | Envelope[] = page(ZONES),
  ): KeelMockClient {
    return client()
      .answer('dns.zone.list', zones)
      .answer('keel.account.options', [ok(ACCOUNTS), ...answers]);
  }

  function choices(...pairs: [string, string][]): Envelope {
    return ok({ data: pairs.map(([value, label]) => ({ value, label })), more: false });
  }

  function cells(element: HTMLElement): string[] {
    return texts(element.querySelectorAll('.body .row [data-column="account"] .remote'));
  }

  it('prints the label of the options function and keeps the raw value in the title', async () => {
    const mock = labelled([choices(['acme', 'ACME Ltd'])]);
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    expect(cells(element)).toEqual(['ACME Ltd', 'ACME Ltd']);
    expect(
      [...element.querySelectorAll('.body .row [data-column="account"] .remote')].map((cell) =>
        cell.getAttribute('title'),
      ),
    ).toEqual(['acme', 'acme']);
    expect(mock.callsOf('keel.account.options').at(-1)?.params).toEqual({ values: ['acme'] });
  });

  it('leaves a value without an answer raw', async () => {
    const rows = ZONES.map((zone, index) => ({ ...zone, account: index === 0 ? 'acme' : 'ghost' }));
    const mock = labelled([choices(['acme', 'ACME Ltd'])], page(rows));
    const fixture = await render(mock);
    expect(cells(fixture.nativeElement)).toEqual(['ACME Ltd', 'ghost']);
    expect(mock.callsOf('keel.account.options').at(-1)?.params).toEqual({
      values: ['acme', 'ghost'],
    });
  });

  it('asks only for the new values of a second page', async () => {
    const second = ZONES.map((zone) => ({ ...zone, account: 'globe' }));
    const mock = labelled(
      [choices(['acme', 'ACME Ltd']), choices(['globe', 'Globe Inc'])],
      [
        ok({ data: ZONES, total: 60, totals: null }),
        ok({ data: [...ZONES, ...second], total: 60, totals: null }),
      ],
    );
    const fixture = await render(mock);
    fixture.componentInstance['table']()?.goTo(2);
    await settle(fixture);
    expect(
      mock
        .callsOf('keel.account.options')
        .slice(1)
        .map((call) => call.params),
    ).toEqual([{ values: ['acme'] }, { values: ['globe'] }]);
    expect(cells(fixture.nativeElement)).toContain('Globe Inc');
  });

  it('leaves the raw values when the options function fails', async () => {
    const failed: Envelope = { ok: false, error: { code: 'internal', key: 'keel.error.internal' } };
    const mock = labelled([failed]);
    const fixture = await render(mock);
    expect(cells(fixture.nativeElement)).toEqual(['acme', 'acme']);
  });
});

describe('the columns that do not fit', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  function shown(element: HTMLElement): string[] {
    return [...element.querySelectorAll<HTMLElement>('[role="columnheader"][data-column]')].map(
      (header) => header.dataset['column'] ?? '',
    );
  }

  it('hides the last columns while the width is short, keeps the main and the status and shows all when it is unknown', async () => {
    const fixture = await render(client());
    const element: HTMLElement = fixture.nativeElement;
    expect(shown(element)).toEqual(['name', 'records', 'status', 'dnssec', 'account']);
    fixture.componentInstance.width.set(484);
    await settle(fixture);
    expect(shown(element)).toEqual(['name', 'records', 'status']);
    fixture.componentInstance.width.set(2000);
    await settle(fixture);
    expect(shown(element)).toEqual(['name', 'records', 'status', 'dnssec', 'account']);
  });

  function lowerBound(width: PhxColumn<Row>['width']): number {
    if (typeof width === 'number') {
      return width;
    }
    return Number(/minmax\((\d+)px/.exec(String(width))?.[1]);
  }

  it('leaves room for both buttons of the head when the main column takes the spare width', async () => {
    const zones = ZONES.map((zone) => ({ ...zone, name: 'x'.repeat(80) }));
    const fixture = await render(
      new KeelMockClient({
        boot: BOOT,
        descriptors: [LIST],
        catalogue: { lang: 'en', messages: MESSAGES },
        answers: {
          'dns.zone.list': page(zones, { records: 8 }),
          'keel.account.options': ok(ACCOUNTS),
        },
      }),
    );
    const element: HTMLElement = fixture.nativeElement;
    fixture.componentInstance.width.set(850);
    await settle(fixture);
    const visible = shown(element);
    expect(visible).toEqual(['name', 'records', 'status', 'dnssec', 'account']);
    const floor = fixture.componentInstance
      .tableColumns()
      .filter((column) => visible.includes(column.key))
      .reduce((sum, column) => sum + lowerBound(column.width), 0);
    expect(floor).toBe(850 - 100 - 46);
  });

  it('a stored choice of the user wins over the automatic hiding', async () => {
    const fixture = await render(prefClient({ hidden: [] }));
    fixture.componentInstance.width.set(560);
    await settle(fixture);
    expect(shown(fixture.nativeElement)).toEqual([
      'name',
      'records',
      'status',
      'dnssec',
      'account',
    ]);
  });

  it('showing a hidden column stores the whole set as the choice of the user', async () => {
    const mock = prefClient({});
    const fixture = await render(mock);
    fixture.componentInstance.width.set(560);
    await settle(fixture);
    fixture.componentInstance['hideColumns'](['account']);
    await settle(fixture);
    expect(mock.callsOf(PREF_SET).map((call) => call.params)).toEqual([
      { key: 'columns.dns.zone.list', value: { hidden: ['account'] } },
    ]);
    expect(shown(fixture.nativeElement)).toEqual(['name', 'records', 'status', 'dnssec']);
  });
});

describe('the columns of messages', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  const WITH_ERROR: Descriptor = {
    ...LIST,
    ui: {
      ...LIST.ui!,
      columns: [...LIST.ui!.columns!, { key: 'error', type: 'text', message: true }],
    },
  };
  const FAILED = ZONES.map((row, index) => ({ ...row, error: index === 1 ? 'refused' : null }));

  function shown(element: HTMLElement): string[] {
    return [...element.querySelectorAll<HTMLElement>('[role="columnheader"][data-column]')].map(
      (header) => header.dataset['column'] ?? '',
    );
  }

  async function reloaded(
    fixture: ComponentFixture<KeelListComponent>,
    mock: KeelMockClient,
    rows: readonly Row[],
  ): Promise<void> {
    mock.answer('dns.zone.list', page(rows));
    fixture.componentInstance.refresh();
    await settle(fixture);
    await settle(fixture);
  }

  it('is left out while no loaded row has a value and comes back with one', async () => {
    const mock = client({ descriptors: [WITH_ERROR] });
    const fixture = await render(mock, WITH_ERROR);
    const element: HTMLElement = fixture.nativeElement;
    expect(shown(element)).not.toContain('error');
    expect(fixture.componentInstance.visibleColumns()).toContain('error');
    await reloaded(fixture, mock, FAILED);
    expect(shown(element)).toContain('error');
    await reloaded(fixture, mock, ZONES);
    expect(shown(element)).not.toContain('error');
  });

  it('stays switched off by the person when a value appears and is not stored as such while only empty', async () => {
    const mock = prefClient({});
    const fixture = await render(mock, WITH_ERROR);
    const element: HTMLElement = fixture.nativeElement;
    const list = fixture.componentInstance;
    list['hideColumns'](['error', 'records']);
    await settle(fixture);
    expect(list.hiddenColumns()).toEqual(['records']);
    await reloaded(fixture, mock, FAILED);
    expect(shown(element)).toContain('error');
    list['hideColumns'](['records', 'error']);
    await settle(fixture);
    await reloaded(fixture, mock, ZONES);
    await reloaded(fixture, mock, FAILED);
    expect(list.hiddenColumns()).toEqual(['records', 'error']);
    expect(shown(element)).not.toContain('error');
  });

  it('is shown empty once the person switches it on', async () => {
    const fixture = await render(prefClient({}), WITH_ERROR);
    fixture.componentInstance['hideColumns']([]);
    await settle(fixture);
    expect(shown(fixture.nativeElement)).toContain('error');
  });
});

describe('the wrapped primary cell', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  function primaryAs(type: 'text' | 'link'): Descriptor {
    return {
      ...LIST,
      ui: {
        ...LIST.ui!,
        columns: LIST.ui!.columns!.map((column) => (column.primary ? { ...column, type } : column)),
      },
    };
  }

  function wrapped(element: HTMLElement): Element[] {
    return [...element.querySelectorAll('.body .row [data-column="name"] .wrapped')];
  }

  it('a text primary column stays on one line and keeps the whole text in the title', async () => {
    const fixture = await render(client(), primaryAs('text'));
    expect(
      wrapped(fixture.nativeElement).map((cell) => [cell.textContent, cell.getAttribute('title')]),
    ).toEqual([
      ['a.org', 'a.org'],
      ['b.org', 'b.org'],
    ]);
    expect(wrapped(fixture.nativeElement).map((cell) => cell.getAttribute('data-lines'))).toEqual([
      '1',
      '1',
    ]);
  });

  it('a link primary column keeps the table cell', async () => {
    const fixture = await render(client(), primaryAs('link'));
    expect(wrapped(fixture.nativeElement)).toEqual([]);
  });
});

describe('the column mapping', () => {
  const MESSAGES_ONLY = { keel: { value: { true: 'Yes', false: 'No' } } };
  const scope = {
    messages: MESSAGES_ONLY,
    zone: 'Europe/Budapest',
    locale: 'en',
    choices: () => null,
  };

  it('date and datetime become date columns in UTC and in the zone of the principal', () => {
    const day = toColumn(LIST, { key: 'due', type: 'date' }, scope);
    expect(day.type).toBe('date');
    expect(day.dateFormat).toEqual({ dateStyle: 'medium', timeZone: 'UTC' });
    const moment = toColumn(LIST, { key: 'updatedAt', type: 'datetime' }, scope);
    expect(moment.type).toBe('date');
    expect(moment.locale).toBe('en');
    expect(moment.dateFormat).toEqual({
      dateStyle: 'medium',
      timeStyle: 'short',
      timeZone: 'Europe/Budapest',
    });
    expect(
      toColumn(LIST, { key: 'at', type: 'datetime' }, { ...scope, zone: 'Mars/Olympus' })
        .dateFormat,
    ).toEqual({ dateStyle: 'medium', timeStyle: 'short', timeZone: 'UTC' });
    expect(usableZone('Mars/Olympus')).toBe('UTC');
  });

  it('a boolean becomes an icon column with the shared yes and no labels', () => {
    const flag = toColumn(LIST, { key: 'signed', type: 'boolean' }, scope);
    expect(flag.type).toBe('icon');
    expect(flag.value?.({ signed: true })).toEqual({
      icon: 'check',
      color: 'success',
      label: 'Yes',
    });
    expect(flag.value?.({ signed: false })).toEqual({ icon: 'minus', color: 'muted', label: 'No' });
    expect(flag.value?.({ signed: null })).toBeNull();
  });

  it('a status value outside the map falls back to the default tone and the raw value', () => {
    const status = toColumn(
      LIST,
      { key: 'status', type: 'status', map: { active: 'success', gone: 'neutral' } },
      scope,
    );
    expect(status.value?.({ status: 'active' })).toEqual({ status: 'success', label: 'active' });
    expect(status.value?.({ status: 'gone' })).toEqual({ status: 'default', label: 'gone' });
    expect(status.value?.({ status: 'odd' })).toEqual({ status: 'default', label: 'odd' });
    expect(status.value?.({ status: null })).toEqual({ status: 'none', label: '' });
  });
});

describe('the cell values and widths', () => {
  const scope = {
    messages: { dns: { zone: { level: { admin: 'Administrator' } } } },
    zone: 'UTC',
    locale: 'en',
    choices: () => null,
  };

  it('a text cell prints an object or an array as compact json and a scalar as it is', () => {
    const text = toColumn(LIST, { key: 'value', type: 'text' }, scope);
    expect(text.value?.({ value: { a: [1, 2] } })).toBe('{"a":[1,2]}');
    expect(text.value?.({ value: {} })).toBe('');
    expect(text.value?.({ value: [] })).toBe('');
    expect(text.value?.({ value: ['host', 'dns', 3] })).toBe('host, dns, 3');
    expect(text.value?.({ value: ['host', { a: 1 }] })).toBe('["host",{"a":1}]');
    expect(text.value?.({ value: ['host', null] })).toBe('["host",null]');
    expect(text.value?.({ value: 'plain' })).toBe('plain');
    expect(text.value?.({ value: null })).toBeNull();
  });

  it('a text cell with static filter options prints the label of the filter and falls back to the raw value', () => {
    const level = toColumn(
      LIST,
      { key: 'level', type: 'text', filter: { options: ['admin', 'guest'] } },
      scope,
    );
    expect(level.value?.({ level: 'admin' })).toBe('Administrator');
    expect(level.value?.({ level: 'guest' })).toBe('guest');
  });

  it('the primary column asks for 220 px and the other text columns for 120 px when there are no rows', () => {
    const named = {
      ...scope,
      messages: { dns: { zone: { column: { name: 'Name', note: 'Note' } } } },
    };
    expect(toColumn(LIST, { key: 'name', type: 'link', primary: true }, named)).toMatchObject({
      width: 'minmax(220px, 220fr)',
      minWidth: 220,
    });
    expect(toColumn(LIST, { key: 'note', type: 'text' }, named)).toMatchObject({
      width: 'minmax(120px, 120fr)',
      minWidth: 120,
    });
  });

  it('a column of a known type is as wide as its content in either locale and not narrower than its label', () => {
    const named = {
      ...scope,
      messages: {
        dns: {
          zone: {
            column: { at: 'At', due: 'Due', signed: 'On', level: 'Level' },
            level: { admin: 'Administrator of everything' },
          },
        },
      },
    };
    const moment = (locale: string): number | string | undefined =>
      toColumn(LIST, { key: 'at', type: 'datetime' }, { ...named, locale }).width;
    expect(moment('en')).toBeGreaterThanOrEqual(176);
    expect(moment('ru')).toBeGreaterThanOrEqual(176);
    expect(toColumn(LIST, { key: 'due', type: 'date' }, named).width).toBeLessThan(
      moment('en') as number,
    );
    expect(toColumn(LIST, { key: 'signed', type: 'boolean' }, named)).toMatchObject({
      width: 40,
      minWidth: 40,
    });
    const long = {
      ...named,
      messages: { dns: { zone: { column: { signed: 'Signed by the registry' } } } },
    };
    expect(toColumn(LIST, { key: 'signed', type: 'boolean' }, long).width).toBeGreaterThan(150);
    const levels = toColumn(
      LIST,
      { key: 'level', type: 'status', map: { admin: 'success', guest: 'neutral' } },
      named,
    );
    expect(levels.width).toBeGreaterThan(200);
  });

  it('a long label widens a text column so the header stays whole', () => {
    const wide = {
      ...scope,
      messages: { dns: { zone: { column: { note: 'An effective schedule of the note' } } } },
    };
    const note = toColumn(LIST, { key: 'note', type: 'text' }, wide);
    expect(note.minWidth).toBeGreaterThan(120);
    expect(note.width).toBe(`minmax(${note.minWidth}px, ${note.minWidth}fr)`);
  });
});

describe('the columns that fit the table', () => {
  function column(
    key: string,
    minWidth: number,
    extra: Partial<PhxColumn<Row>> = {},
  ): PhxColumn<Row> {
    return { key, label: key, minWidth, ...extra };
  }

  const columns = [
    column('name', 300, { primary: true }),
    column('state', 150, { type: 'status' }),
    column('seen', 100),
    column('note', 200),
    column('code', 150),
  ];
  const none = new Set<string>();

  it('keeps every column when they fit or the width is not measured', () => {
    expect(hiddenToFit(columns, null, 1000, 100, none)).toBeNull();
    expect(hiddenToFit(columns, null, 0, 100, none)).toBeNull();
  });

  it('hides from the end of the order until the rest fits with the service columns', () => {
    expect(hiddenToFit(columns, null, 800, 100, none)).toEqual(['code', 'note']);
    expect(hiddenToFit(columns, null, 900, 100, none)).toEqual(['code']);
  });

  it('never hides the main column, a status or a column that is sorted or filtered', () => {
    expect(hiddenToFit(columns, null, 100, 100, new Set(['note']))).toEqual(['code', 'seen']);
  });

  it('counts from the end of the order of the user and skips the columns that are not in it', () => {
    expect(hiddenToFit(columns, ['code', 'name', 'note', 'state'], 700, 100, none)).toEqual([
      'note',
    ]);
  });
});

describe('the empty state of a list', () => {
  afterEach(() => TestBed.resetTestingModule());

  const FAILED: Envelope = { ok: false, error: { code: 'internal', key: 'keel.error.internal' } };

  function emptyClient(descriptor: Descriptor = LIST, answer: Envelope = page([])): KeelMockClient {
    return client({ descriptors: [descriptor] }).answer(descriptor.name, answer);
  }

  function offPanel(): Descriptor {
    const ui = LIST.ui;
    if (!ui) {
      throw new Error('the descriptor has no ui');
    }
    return {
      ...LIST,
      ui: {
        ...ui,
        actions: [...(ui.actions ?? []), { id: 'run', role: 'external', screen: 'dns.zone.edit' }],
        row_actions: [...(ui.row_actions ?? []), 'run'],
        empty: { title: 'dns.zone.empty', action: 'run' },
      },
    };
  }

  it('an empty list says its title only: no icon and no repeat of the action of the panel', async () => {
    const fixture = await render(emptyClient());
    const element: HTMLElement = fixture.nativeElement;
    const empty = must(element.querySelector('phx-data-table .bare'), 'empty state');
    expect(empty.querySelector('[role="heading"]')?.textContent?.trim()).toBe('No zones yet');
    expect(empty.querySelector('phx-icon, button')).toBeNull();
    expect(element.querySelector('phx-list-table-placeholder')).toBeNull();
    expect(pill(element).map((button) => button.getAttribute('data-action'))).toContain('create');
  });

  it('an empty action that the panel does not hold is a plain button', async () => {
    const descriptor = offPanel();
    const fixture = await render(emptyClient(descriptor), descriptor);
    const element: HTMLElement = fixture.nativeElement;
    expect(pill(element).map((button) => button.getAttribute('data-action'))).not.toContain('run');
    const button = must(
      element.querySelector<HTMLButtonElement>('.bare button[data-empty-action]'),
      'empty action',
    );
    expect(button.textContent?.trim()).toBe('Run');
    expect(element.querySelector('phx-list-table-placeholder')).toBeNull();
  });

  it('a search without a result keeps the message of the table', async () => {
    const fixture = await render(emptyClient());
    fixture.componentInstance['searchTable']('x');
    await settle(fixture);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('div.bare')).toBeNull();
    expect(element.querySelector('phx-list-table-placeholder')).not.toBeNull();
  });

  it('a failed load says so first and offers a plain retry under the words', async () => {
    const mock = emptyClient(LIST, FAILED);
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const failed = must(element.querySelector('phx-data-table .bare'), 'failed state');
    expect(failed.querySelector('[role="heading"]')?.textContent?.trim()).toBe(
      'Could not load the data',
    );
    expect(element.querySelector('phx-list-table-placeholder')).toBeNull();
    const asked = mock.callsOf(LIST.name).length;
    must(failed.querySelector<HTMLButtonElement>('button[data-retry]'), 'retry').click();
    await settle(fixture);
    expect(mock.callsOf(LIST.name).length).toBe(asked + 1);
  });
});

describe('the list helpers', () => {
  it('an event mask matches like the scope masks of the server', () => {
    expect(maskMatches('dns.zone.*', 'dns.zone.created')).toBe(true);
    expect(maskMatches('dns.zone.*', 'dns.zone.record.created')).toBe(true);
    expect(maskMatches('dns.zone.*', 'dns.zone.')).toBe(false);
    expect(maskMatches('dns.zone.*', 'dns.zone')).toBe(false);
    expect(maskMatches('dns.zone.*', 'dns.zones.created')).toBe(false);
    expect(maskMatches('dns.zone.created', 'dns.zone.created')).toBe(true);
    expect(maskMatches('dns.zone.created', 'dns.zone.deleted')).toBe(false);
  });
});

describe('a list with a column of messages', () => {
  afterEach(() => TestBed.resetTestingModule());

  const ui = LIST.ui;
  const descriptor: Descriptor = {
    ...LIST,
    ui: {
      ...ui,
      title: 'dns.zone.list.title',
      columns: [
        {
          key: 'function',
          type: 'link',
          primary: true,
          message: true,
          to: { screen: 'dns.zone.edit', params: { id: '$id' } },
        },
        { key: 'error', type: 'text', message: true },
      ],
    },
  };
  const rows = [{ id: 'z1', function: 'dns.zone.sync', error: 'dns.zone.error.stale: serial 4' }];
  const answered = (): KeelMockClient =>
    new KeelMockClient({
      boot: BOOT,
      descriptors: [descriptor],
      catalogue: {
        lang: 'en',
        messages: {
          keel: { title: 'Title' },
          dns: {
            zone: { sync: { title: 'Send the zone' }, error: { stale: 'The zone is stale' } },
          },
        },
      },
      answers: { 'dns.zone.list': page(rows) },
    });

  it('draws the words in the full list and in the card of the home page', async () => {
    const full = await render(answered(), descriptor);
    expect(full.nativeElement.textContent).toContain('The zone is stale: serial 4');
    expect(full.nativeElement.textContent).not.toContain('dns.zone.error.stale');

    TestBed.resetTestingModule();
    const card = await render(answered(), descriptor);
    card.componentRef.setInput('compact', 5);
    card.detectChanges();
    await settle(card);
    const cell = card.nativeElement.querySelector('keel-compact-table td[data-column="error"]');
    expect(cell?.textContent?.trim()).toBe('The zone is stale: serial 4');
    const named = card.nativeElement.querySelector('keel-compact-table td[data-column="function"]');
    expect(named?.textContent?.trim()).toBe('Send the zone');
  });
});

describe('a list whose page carries a notice', () => {
  const NOTICE: Notice = {
    tone: 'danger',
    title: 'No answer',
    text: 'The host is silent.',
    command: 'systemctl status dock',
    open: { label: 'Edit host', screen: 'dns.zone.edit', params: { id: 'z1' } },
  };
  const noticed = (data: readonly Row[]): Envelope =>
    ok({ data, total: data.length, totals: null, notice: NOTICE });

  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  it('draws the panel in the place of the table, keeps the header and opens the screen of its button', async () => {
    const fixture = await render(client().answer('dns.zone.list', noticed([])));
    const element: HTMLElement = fixture.nativeElement;
    const opened = jest.spyOn(TestBed.inject(KeelNavigation), 'screen').mockResolvedValue(true);
    expect(element.querySelector('phx-page-header [data-action="create"]')).not.toBeNull();
    expect(element.querySelector('phx-data-table')?.classList).toContain('table_gone');
    const panel = must(
      element.querySelector('keel-list-notice[data-tone="danger"] phx-banner.status_danger'),
      'notice',
    );
    expect(panel.textContent).toContain('No answer');
    expect(panel.textContent).toContain('The host is silent.');
    expect(panel.querySelector('.note__command code')?.textContent).toBe('systemctl status dock');
    expect(panel.querySelector('phx-clipboard')).not.toBeNull();
    must(panel.querySelector<HTMLButtonElement>('button[data-notice-open]'), 'open').click();
    expect(opened).toHaveBeenCalledWith({ screen: 'dns.zone.edit', params: { id: 'z1' } });
  });

  const REBUILD: Action = {
    id: 'rebuild',
    role: 'button',
    function: 'dns.zone.rebuild',
    notice_only: true,
  };

  async function offered(action: Action): Promise<HTMLElement> {
    const descriptor: Descriptor = {
      ...LIST,
      ui: { ...uiOf(LIST), actions: [...(uiOf(LIST).actions ?? []), action] },
    };
    const open = { label: 'Restore', screen: 'dns.zone.list', action: action.id };
    const answer = ok({ data: [], total: 0, totals: null, notice: { ...NOTICE, open } });
    const fixture = await render(client().answer('dns.zone.list', answer), descriptor);
    return fixture.nativeElement;
  }

  it('runs an action of the list from the button of the notice and keeps it off the header', async () => {
    const element = await offered(REBUILD);
    const ran = jest.spyOn(TestBed.inject(KeelActionRunner), 'run').mockResolvedValue(null);
    expect(element.querySelector('[data-action="rebuild"]')).toBeNull();
    must(element.querySelector<HTMLButtonElement>('button[data-notice-open]'), 'run').click();
    expect(ran).toHaveBeenCalledWith(expect.objectContaining({ action: REBUILD, rows: [] }));
  });

  it('offers no button for an action that lacks a param of the screen', async () => {
    const element = await offered({ ...REBUILD, params: { source: '$screen.params.source_id' } });
    expect(element.querySelector('keel-list-notice')).not.toBeNull();
    expect(element.querySelector('button[data-notice-open]')).toBeNull();
  });

  it('draws the rows under the notice, and the table alone once the notice is gone', async () => {
    const mock = client().answer('dns.zone.list', [noticed(ZONES), page(ZONES)]);
    const fixture = await render(mock);
    const element: HTMLElement = fixture.nativeElement;
    const panel = must(element.querySelector('keel-list-notice'), 'notice');
    const table = must(element.querySelector('phx-data-table'), 'table');
    expect(table.classList).not.toContain('table_gone');
    expect(rows(element)).toHaveLength(2);
    expect(panel.compareDocumentPosition(table) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fixture.componentInstance.refresh();
    await settle(fixture);
    expect(element.querySelector('keel-list-notice')).toBeNull();
  });

  it('draws the notice in the place of the rows of a home card', async () => {
    const fixture = await render(client().answer('dns.zone.list', noticed([])));
    fixture.componentRef.setInput('compact', 5);
    fixture.detectChanges();
    await settle(fixture);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('keel-list-notice')).not.toBeNull();
    expect(element.querySelector('phx-list-table')).toBeNull();
    expect(element.querySelector('keel-compact-table')).toBeNull();
  });
});

describe('a filter that stays in sight', () => {
  const PINNED: Descriptor = {
    ...LIST,
    ui: {
      ...LIST.ui!,
      columns: LIST.ui!.columns!.map((column) =>
        column.key === 'status' ? { ...column, pinned: 'dns.zone.anyStatus' } : column,
      ),
    },
  };

  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  async function shown() {
    const mock = client({ descriptors: [PINNED] });
    const fixture = await render(mock, PINNED);
    const element: HTMLElement = fixture.nativeElement;
    const chip = must(
      element.querySelector<HTMLButtonElement>('button[data-pinned="status"]'),
      'pill',
    );
    return { mock, fixture, element, chip };
  }

  it('says the words while nothing is chosen, then the choice made in the filter of the column, and clears', async () => {
    const { mock, fixture, chip } = await shown();
    expect(chip.textContent?.trim()).toBe('Status: any');
    chip.click();
    refresh(fixture);
    expect(texts(overlay('phx-column-filter phx-checkbox'))).toEqual(['Active', 'Suspended']);
    for (const box of overlay('phx-column-filter phx-checkbox input')) {
      box.click();
    }
    refresh(fixture);
    must(overlay('phx-column-filter button[type="submit"]')[0], 'apply button').click();
    await settle(fixture);
    expect(chip.textContent?.trim()).toBe('Status: Active +1');
    expect(fixture.componentInstance.tableFilters()).toEqual([
      { key: 'status', value: ['active', 'suspended'] },
    ]);
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toMatchObject({
      filters: [{ key: 'status', value: ['active', 'suspended'] }],
    });
    chip.click();
    refresh(fixture);
    must(overlay('phx-column-filter .buttons button')[1], 'reset button').click();
    await settle(fixture);
    expect(chip.textContent?.trim()).toBe('Status: any');
    expect(fixture.componentInstance.tableFilters()).toEqual([]);
  });

  it('gives way, in the header too, to a choice made elsewhere', async () => {
    const yielding: Descriptor = {
      ...PINNED,
      ui: {
        ...PINNED.ui!,
        columns: PINNED.ui!.columns!.map((column) =>
          column.key === 'status' && column.filter
            ? { ...column, filter: { ...column.filter, unless: 'zone' } }
            : column,
        ),
      },
    };
    const fixture = await render(client({ descriptors: [yielding] }), yielding, { zone: 'z1' });
    const element: HTMLElement = fixture.nativeElement;
    const status = () => fixture.componentInstance.columns().find(({ key }) => key === 'status');
    expect(element.querySelector('button[data-pinned="status"]')).toBeNull();
    expect(status()?.filterable).toBeFalsy();
    fixture.componentRef.setInput('params', {});
    await settle(fixture);
    expect(element.querySelector('button[data-pinned="status"]')).not.toBeNull();
    expect(status()?.filterable).toBe(true);
  });

  it('closes on Escape giving the focus back, and goes with its column', async () => {
    const { fixture, element, chip } = await shown();
    chip.focus();
    chip.click();
    refresh(fixture);
    await settle(fixture);
    expect(chip.getAttribute('aria-expanded')).toBe('true');
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    await settle(fixture);
    expect(overlay('phx-column-filter')).toHaveLength(0);
    expect(chip.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(chip);
    fixture.componentRef.setInput('descriptor', {
      ...PINNED,
      ui: { ...PINNED.ui!, columns: PINNED.ui!.columns!.filter(({ key }) => key !== 'status') },
    });
    await settle(fixture);
    expect(element.querySelector('button[data-pinned]')).toBeNull();
  });
});

describe('a pinned filter whose options come from the server', () => {
  const PINNED: Descriptor = {
    ...LIST,
    ui: {
      ...LIST.ui!,
      columns: LIST.ui!.columns!.map((column) =>
        column.key === 'account' ? { ...column, pinned: 'dns.zone.anyStatus' } : column,
      ),
    },
  };
  const found = (more: boolean, ...pairs: [string, string][]): Envelope =>
    ok({ data: pairs.map(([value, label]) => ({ value, label })), more });
  const first = (more = false): Envelope =>
    found(more, ['acme', 'ACME Ltd'], ['globe', 'Globe Inc']);
  const labels = found(false, ['acme', 'ACME Ltd']);
  const failed: Envelope = { ok: false, error: { code: 'internal', key: 'keel.error.internal' } };

  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  async function shown(answers: Envelope[]) {
    const mock = client({ descriptors: [PINNED] }).answer('keel.account.options', answers);
    const fixture = await render(mock, PINNED);
    const element: HTMLElement = fixture.nativeElement;
    const chip = must(
      element.querySelector<HTMLButtonElement>('button[data-pinned="account"]'),
      'pill',
    );
    const asked = () => mock.callsOf('keel.account.options').map((call) => call.params);
    return { fixture, chip, asked };
  }

  const boxes = () => texts(overlay('phx-column-filter phx-checkbox'));
  const submit = () => must(overlay('phx-column-filter button[type="submit"]')[0], 'apply').click();

  it('searches and loads more, and a chosen value outside the options can be unticked', async () => {
    const zeta = found(false, ['zeta', 'Zeta']);
    const { fixture, chip, asked } = await shown([
      first(true),
      labels,
      found(false, ['initech', 'Initech']),
      zeta,
      zeta,
      first(),
    ]);
    chip.click();
    refresh(fixture);
    expect(boxes()).toEqual(['ACME Ltd', 'Globe Inc']);
    must(overlay('phx-column-filter .more-bar button')[0], 'load more').click();
    refresh(fixture);
    expect(boxes()).toEqual(['ACME Ltd', 'Globe Inc', 'Initech']);
    expect(asked().at(-1)).toEqual({ limit: OPTIONS_LIMIT, cursor: 'globe' });

    const search = overlay('phx-column-filter phx-input input')[0] as HTMLInputElement;
    search.value = 'ze';
    search.dispatchEvent(new Event('input'));
    await new Promise((done) => setTimeout(done, 350));
    refresh(fixture);
    expect(asked().at(-1)).toEqual({ limit: OPTIONS_LIMIT, search: 'ze' });
    expect(boxes()).toEqual(['Zeta']);
    must(overlay('phx-column-filter phx-checkbox input')[0], 'zeta').click();
    refresh(fixture);
    submit();
    await settle(fixture);

    chip.click();
    refresh(fixture);
    await settle(fixture);
    expect(chip.textContent?.trim()).toBe('Account: Zeta');
    expect(boxes()).toEqual(['Zeta', 'ACME Ltd', 'Globe Inc']);
    const ticked = must(overlay('phx-column-filter phx-checkbox input')[0], 'zeta');
    expect((ticked as HTMLInputElement).checked).toBe(true);
    (ticked as HTMLInputElement).click();
    refresh(fixture);
    submit();
    await settle(fixture);
    expect(chip.textContent?.trim()).toBe('Account: any');
    expect(fixture.componentInstance.tableFilters()).toEqual([]);
  });

  it('stays a pill when its options failed and asks for them again on opening', async () => {
    const { fixture, chip, asked } = await shown([failed, labels, first()]);
    expect(fixture.componentInstance.columns()[4].filterRemote).toBe(true);
    chip.click();
    refresh(fixture);
    await settle(fixture);
    expect(boxes()).toEqual(['ACME Ltd', 'Globe Inc']);
    expect(asked()).toEqual([
      { limit: OPTIONS_LIMIT },
      { values: ['acme'] },
      { limit: OPTIONS_LIMIT },
    ]);
  });

  it('asks again for failed options when the person reloads, and not for loaded ones', async () => {
    const { fixture, asked } = await shown([failed, labels, first()]);
    fixture.componentInstance.refresh();
    await settle(fixture);
    fixture.componentInstance.refresh();
    await settle(fixture);
    expect(asked()).toEqual([
      { limit: OPTIONS_LIMIT },
      { values: ['acme'] },
      { limit: OPTIONS_LIMIT },
    ]);
  });
});

describe('the relative moments of a full list', () => {
  const SEEN: Descriptor = {
    ...LIST,
    ui: {
      ...LIST.ui!,
      columns: [...LIST.ui!.columns!, { key: 'seen', type: 'datetime', relative: true }],
    },
  };

  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    jest.restoreAllMocks();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  it('tells an age beside the full moment and renews it by one timer that stops with the column', async () => {
    const started = Date.now();
    const clock = jest.spyOn(Date, 'now').mockReturnValue(started);
    const timers = jest.spyOn(window, 'setInterval');
    const cleared = jest.spyOn(window, 'clearInterval');
    const ticking = (): number[] =>
      timers.mock.calls.flatMap(([, delay], index) => (delay === RELATIVE_TICK_MS ? [index] : []));
    const seen = new Date(started - 4 * 3_600_000).toISOString();
    const mock = client({ descriptors: [SEEN] }).answer(
      'dns.zone.list',
      page(ZONES.map((zone) => ({ ...zone, seen }))),
    );
    const fixture = await render(mock, SEEN);
    const element: HTMLElement = fixture.nativeElement;
    const age = must(element.querySelector('.body [data-column="seen"] phx-age'), 'age');
    const short = (): string => age.querySelector('[aria-hidden]')?.textContent ?? '';
    expect(short()).toMatch(/^4\s?(h|ч)/);
    expect(age.getAttribute('title')).toMatch(/\d{4}/);
    expect(age.querySelector('.phx-visually-hidden')?.textContent).toBe(age.getAttribute('title'));
    expect(ticking()).toHaveLength(1);
    const [index] = ticking();
    clock.mockReturnValue(started + 3_600_000);
    (timers.mock.calls[index!]![0] as unknown as () => void)();
    await settle(fixture);
    expect(short()).toMatch(/^5\s?(h|ч)/);
    fixture.componentInstance.hiddenColumns.set(['seen']);
    await settle(fixture);
    expect(cleared).toHaveBeenCalledWith(timers.mock.results[index!]!.value);
  });

  it('an empty moment holds an empty element for the dash', async () => {
    const mock = client({ descriptors: [SEEN] }).answer(
      'dns.zone.list',
      page(ZONES.map((zone) => ({ ...zone, seen: null }))),
    );
    const element: HTMLElement = (await render(mock, SEEN)).nativeElement;
    expect(element.querySelector('.body [data-column="seen"] .blank')?.textContent).toBe('');
  });

  it('starts no timer while no relative column is shown', async () => {
    const timers = jest.spyOn(window, 'setInterval');
    await render(client());
    expect(timers.mock.calls.filter(([, delay]) => delay === RELATIVE_TICK_MS)).toEqual([]);
  });
});

describe('the cells and the cards of a list', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  function answering(rows: readonly Row[]): KeelMockClient {
    return client().answer('dns.zone.list', page(rows));
  }

  function blanks(element: HTMLElement): (string | null)[] {
    return [...element.querySelectorAll('.body .row [data-column]')]
      .filter((cell) =>
        [...cell.querySelectorAll('.value, .remote, .blank, .words')].some(
          (node) => node.textContent === '',
        ),
      )
      .map((cell) => cell.getAttribute('data-column'));
  }

  it('an empty cell holds an empty element for the dash, a filled one and a flag do not', async () => {
    const fixture = await render(
      answering([
        { id: 'z1', name: 'a.org', records: null, status: null, dnssec: null, account: '' },
      ]),
    );
    expect(blanks(fixture.nativeElement)).toEqual(['records', 'status', 'account']);
  });

  it('a collapsed card of a narrow screen says the status of its row', async () => {
    const narrow = of({ matches: true, breakpoints: {} });
    const fixture = await render(answering(ZONES), LIST, undefined, [
      { provide: BreakpointObserver, useValue: { observe: () => narrow, isMatched: () => true } },
    ]);
    const element: HTMLElement = fixture.nativeElement;
    expect(texts(element.querySelectorAll('.card__head .card-state'))).toEqual([
      'Active',
      'Suspended',
    ]);
    expect(
      [...element.querySelectorAll('.card__head .card-state__mark')].map((mark) =>
        mark.getAttribute('data-status'),
      ),
    ).toEqual(['success', 'warning']);
  });

  async function noted(value: string): Promise<Element> {
    const descriptor: Descriptor = {
      ...LIST,
      ui: {
        ...LIST.ui!,
        columns: LIST.ui!.columns!.map((column) =>
          column.key === 'account' ? { key: column.key, type: 'text' as const } : column,
        ),
      },
    };
    const fixture = await render(
      answering([
        { id: 'z1', name: 'a.org', records: 1, status: 'active', dnssec: true, account: value },
      ]),
      descriptor,
    );
    return must(
      (fixture.nativeElement as HTMLElement).querySelector('[data-column="account"] .wrapped'),
      'wrapped cell',
    );
  }

  it('a wrapped cell may break at its spaces only, each word being one piece', async () => {
    const value = '2001:db8:100::/64 of the edge';
    const cell = await noted(value);
    expect(cell.textContent).toBe(value);
    expect(texts(cell.querySelectorAll('.word'))).toEqual([
      '2001:db8:100::/64',
      'of',
      'the',
      'edge',
    ]);
  });

  it('only a word of 48 characters or more may break between its characters', async () => {
    const cell = await noted(`${'a'.repeat(47)} ${'b'.repeat(48)}`);
    expect(
      [...cell.querySelectorAll('.word')].map((word) => word.classList.contains('word_long')),
    ).toEqual([false, true]);
  });
});

describe('a state that leads somewhere', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  async function stated(narrow: boolean): Promise<HTMLElement> {
    const descriptor: Descriptor = {
      ...LIST,
      ui: {
        ...LIST.ui,
        title: 'dns.zone.list.title',
        columns: [
          { key: 'name', type: 'text', primary: true },
          {
            key: 'status',
            type: 'status',
            map: { active: 'success', suspended: 'warning' },
            text_from: 'statusText',
            links: [{ when: { truthy: 'taskId' }, screen: 'task.get', params: { id: '$taskId' } }],
          },
        ],
        actions: [],
        row_actions: [],
      },
    };
    const mock = client({ descriptors: [descriptor] }).answer(
      'dns.zone.list',
      page([
        { id: 'z1', name: 'a.org', status: 'suspended', statusText: 'Step 2 of 5', taskId: 't1' },
        { id: 'z2', name: 'b.org', status: 'active' },
      ]),
    );
    const screen = of({ matches: narrow, breakpoints: {} });
    const fixture = await render(mock, descriptor, undefined, [
      { provide: BreakpointObserver, useValue: { observe: () => screen, isMatched: () => narrow } },
    ]);
    return fixture.nativeElement;
  }

  it('shows its own word beside the mark, and is a link only for a row with a target', async () => {
    const element = await stated(false);
    const [first, second] = rows(element).map((row) =>
      must(row.querySelector<HTMLElement>('.linked-state'), 'state'),
    );
    expect(texts([first, second])).toEqual(['Step 2 of 5', 'Active']);
    expect(first.querySelector('a')?.getAttribute('href')).toContain('task.get');
    expect(first.querySelector('.card-state__mark')?.getAttribute('data-status')).toBe('warning');
    expect(second.querySelector('a')).toBeNull();
  });

  it('is the same link at the head of a card on a narrow screen', async () => {
    const element = await stated(true);
    const [first, second] = [...element.querySelectorAll('.card__head .card-state')];
    expect(first?.querySelector('a')?.getAttribute('href')).toContain('task.get');
    expect(second?.querySelector('a')).toBeNull();
  });
});
