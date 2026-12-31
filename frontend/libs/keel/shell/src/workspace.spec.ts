import { Location } from '@angular/common';
import { computed, signal, NgZone } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideLocationMocks } from '@angular/common/testing';
import { Router, provideRouter, type Routes } from '@angular/router';
import { KeelBoot, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuGroup, Descriptor } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelNavigation } from '@globalart/keel/renderer';
import { KeelWorkspace } from '@globalart/keel/shell';
import { menuEntries, type MenuEntry } from './layout/sidebar';
import type { WorkspaceTabData } from './workspace/state';
import { KeelTabAreas } from './workspace/tab-areas';
import { KeelChoiceNames } from './workspace/tab-details';
import { KEEL_BOOT } from '@globalart/keel/testing';
import { PhxTabsService, type PhxTab } from '@globalart/phoenix-ui';

function flush(): void {
  TestBed.inject(NgZone).run(() => TestBed.tick());
}

const ADMIN = 'p-admin';
const OTHER = 'p-other';
const KEY = (id: string): string => `keel.workspace.v2.${id}`;
const WIDGETS = KEEL_BOOT.one.dashboard;

const MESSAGES: Record<string, string> = {
  'keel.shell.home.title': 'Overview',
  'dns.zone.list.title': 'Zones',
  'dns.zone.edit.title': 'Edit zone',
  'dns.record.list.title': 'Records',
  'dns.zones.section': 'Zone section',
  'dns.zone.create.title': 'Add a zone',
};

const MENU: BootMenuGroup[] = [
  {
    id: 'dns',
    label: 'dns.group',
    icon: 'globe',
    items: [
      { path: 'zones', label: 'dns.zone.list.title', func: 'dns.zone.list' },
      { path: 'edit', label: 'dns.zone.edit.title', func: 'dns.zone.edit' },
      { path: 'records', label: 'dns.record.list.title', func: 'dns.record.list' },
    ],
  },
];

const SECTIONED: BootMenuGroup[] = [
  {
    id: 'dns',
    label: 'dns.group',
    icon: 'globe',
    items: [
      {
        path: 'dns/zones',
        label: 'dns.zones.section',
        func: 'dns.zone.list',
        children: [
          { path: 'dns/zones/list', label: 'dns.zone.list.title', func: 'dns.zone.list' },
          { path: 'dns/zones/edit', label: 'dns.zone.edit.title', func: 'dns.zone.edit' },
          { path: 'dns/zones/records', label: 'dns.record.list.title', func: 'dns.record.list' },
        ],
      },
    ],
  },
];

const PRODUCT: BootMenuGroup[] = SECTIONED.map((group) => ({
  ...group,
  items: group.items.map((item) => ({ ...item, own_menu: true })),
}));

const DEEP: BootMenuGroup[] = [
  {
    id: 'kube',
    label: 'kube.group',
    icon: 'ship-wheel',
    items: [
      {
        path: 'kube/resources',
        label: 'kube.section',
        func: 'kube.pod.list',
        own_menu: true,
        children: [
          {
            path: 'kube/resources/workloads',
            label: 'kube.workloads',
            func: 'kube.pod.list',
            children: [
              {
                path: 'kube/resources/workloads/pods',
                label: 'kube.pod.list.title',
                func: 'kube.pod.list',
                scoped: true,
              },
            ],
          },
        ],
      },
    ],
  },
];

const NARROWED: BootMenuGroup[] = [
  {
    id: 'kube',
    label: 'kube.group',
    icon: 'ship-wheel',
    items: [
      {
        path: 'kube/resources',
        label: 'kube.section',
        func: 'kube.pod.list',
        own_menu: true,
        switcher: {
          label: 'kube.cluster',
          func: 'kube.cluster.options',
          param: 'cluster',
          narrow: { label: 'kube.ns', func: 'kube.ns.options', param: 'ns' },
        },
        children: [
          {
            path: 'kube/resources/pods',
            label: 'kube.pod.list.title',
            func: 'kube.pod.list',
            scoped: true,
            narrowed: true,
          },
        ],
      },
    ],
  },
];

const ROUTES: Routes = [
  { path: '', pathMatch: 'full', children: [] },
  { path: 'login', children: [] },
  { path: 'f/:func', children: [] },
  { path: '**', children: [] },
];

const LIST = { search: 'a', sort: null, filters: [], page: 2 };
const PODS = '/f/kube.pod.list';
const FIRST_PODS = '/kube/resources/kube.pod.list';
const SECOND_PODS = `${FIRST_PODS}?_tab=2`;

function principalAs(id: string): Boot['principal'] {
  const principal = KEEL_BOOT.one.principal;
  return principal === null || principal === undefined ? null : { ...principal, id };
}

function bootAs(id: string, dashboard: Boot['dashboard'] = [], menu: BootMenuGroup[] = MENU): Boot {
  return { ...KEEL_BOOT.one, principal: principalAs(id), menu, dashboard, shortcuts: [] };
}

const payload = signal<Boot | null>(null);
const bootStub = {
  payload,
  principal: computed(() => payload()?.principal ?? null),
  menu: computed(() => payload()?.menu ?? []),
  views: computed(() => payload()?.views ?? []),
};

interface Question {
  answer(descriptor: Descriptor): void;
  refuse(error: unknown): void;
}

const questions = new Map<string, Question>();
const asked: string[] = [];
const descriptorsStub = {
  get(func: string): Promise<Descriptor> {
    asked.push(func);
    return new Promise((answer, refuse) => questions.set(func, { answer, refuse }));
  },
};

function question(func: string): Question {
  const found = questions.get(func);
  if (found === undefined) {
    throw new Error(`nobody asked for ${func}`);
  }
  return found;
}

async function answer(func: string, title: string): Promise<void> {
  question(func).answer({ name: func, ui: { title } } as Descriptor);
  await settle();
}

async function answerUntitled(func: string): Promise<void> {
  question(func).answer({ name: func } as Descriptor);
  await settle();
}

async function refuse(func: string): Promise<void> {
  question(func).refuse(new Error('forbidden'));
  await settle();
}
const lang = signal<string | null>('en');
const catalogue = signal<Record<string, string>>(MESSAGES);
const i18nStub = {
  lang,
  has: (key: string) => lang() !== null && key in catalogue(),
  t: (key: string) => (i18nStub.has(key) ? (catalogue()[key] ?? key) : key),
};

function workspace(): KeelWorkspace {
  return TestBed.inject(KeelWorkspace);
}

function tabs(): PhxTabsService {
  return TestBed.inject(PhxTabsService);
}

function ids(): string[] {
  return tabs()
    .tabs()
    .map((tab) => tab.id);
}

function tab(id: string): PhxTab {
  const found = tabs()
    .tabs()
    .find((candidate) => candidate.id === id);
  if (found === undefined) {
    throw new Error(`no tab ${id}`);
  }
  return found;
}

interface StoredTabs {
  tabs: PhxTab[];
}

function storedTabs(id: string): PhxTab[] {
  const raw = localStorage.getItem(KEY(id));
  const state: StoredTabs | null = raw === null ? null : JSON.parse(raw);
  return state?.tabs ?? [];
}

function storedIds(id: string): string[] {
  return storedTabs(id).map((item) => item.id);
}

function groupOf(id: string): string | undefined {
  return tab(id).group;
}

function groups(): [string, string | undefined][] {
  return ids().map((id) => [id, groupOf(id)]);
}

function v1Tab(id: string, lastActive = 1, opener?: string, parent?: string) {
  const func = id.slice('/f/'.length).split('?')[0] ?? '';
  return {
    id,
    label: func,
    ...(parent === undefined ? {} : { parent }),
    data: { url: id, func, lastActive, ...(opener === undefined ? {} : { opener }) },
  };
}

async function open(screen: string, params: Record<string, string> = {}): Promise<void> {
  await TestBed.inject(KeelNavigation).screen({ screen, params });
  await settle();
}

function entryOf(menu: BootMenuGroup[], func: string): MenuEntry {
  const found = menuEntries(
    menu.flatMap((group) => group.items),
    (key) => key,
  ).find((entry) => entry.func === func);
  if (found === undefined) {
    throw new Error(`no entry ${func}`);
  }
  return found;
}

async function settle(): Promise<void> {
  flush();
  await new Promise<void>((done) => setTimeout(done, 0));
}

function closedIds(): string[] {
  return workspace()
    .closedTabs()
    .map((closed) => closed.id);
}

async function openPods(first: string, second: string): Promise<void> {
  payload.set(bootAs(ADMIN, [], NARROWED));
  workspace();
  await go(`${PODS}?${first}`);
  await go(`${PODS}?${second}&_tab=2`);
}

function detailsOfPods(): (string | undefined)[] {
  const details = workspace().details();
  return [details.get(FIRST_PODS), details.get(SECOND_PODS)];
}

async function openTwoZones(): Promise<void> {
  await go('/f/dns.zone.list');
  await go('/f/dns.zone.edit?id=z1');
  await go('/f/dns.record.list');
}

function titledTab(
  func: string,
  label: string,
  provisional: WorkspaceTabData['provisional'],
): PhxTab {
  const id = `/f/${func}`;
  return { id, label, data: { url: id, func, lastActive: 1, provisional } };
}

function store(principal: string, saved: PhxTab[]): void {
  localStorage.setItem(
    KEY(principal),
    JSON.stringify({ v: 2, tabs: saved, active: null, lists: {} }),
  );
}

async function go(url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle();
}

function url(): string {
  return TestBed.inject(Router).url;
}

async function choose(func: string): Promise<void> {
  await workspace().openFunc({ func, url: `/f/${func}` });
  await settle();
}

type Release = (allowed: boolean) => void;

function holdScreen(func: string): Release[] {
  const waiting: Release[] = [];
  const hold = (): Promise<boolean> => new Promise<boolean>((done) => waiting.push(done));
  TestBed.inject(Router).resetConfig([
    { path: `f/${func}`, canActivate: [hold], children: [] },
    ...ROUTES,
  ]);
  return waiting;
}

async function travel(steps: number): Promise<void> {
  TestBed.inject(Location).historyGo(steps);
  await settle();
  await settle();
}

describe('the open pages workspace', () => {
  beforeEach(() => {
    localStorage.clear();
    questions.clear();
    asked.length = 0;
    lang.set('en');
    catalogue.set(MESSAGES);
    payload.set(bootAs(ADMIN));
    TestBed.configureTestingModule({
      providers: [
        provideRouter(ROUTES),
        provideLocationMocks(),
        { provide: KeelBoot, useValue: bootStub },
        { provide: KeelI18n, useValue: i18nStub },
        { provide: KeelDescriptors, useValue: descriptorsStub },
        { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
      ],
    });
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it('a screen opens a tab keyed by its path and sorted query without selected, keeping the full url', async () => {
    workspace();
    await go('/f/dns.zone.edit?zone=z0&id=z1&selected=z2');
    expect(tabs().tabs()).toEqual([
      {
        id: '/f/dns.zone.edit?id=z1&zone=z0',
        label: 'Edit zone',
        data: {
          url: '/f/dns.zone.edit?zone=z0&id=z1&selected=z2',
          func: 'dns.zone.edit',
          lastActive: expect.any(Number),
        },
      },
    ]);
    expect(tabs().activeId()).toBe('/f/dns.zone.edit?id=z1&zone=z0');
  });

  it('a repeated navigation activates the tab instead of duplicating it', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit?id=z1');
    await go('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.edit?id=z1']);
    expect(tabs().activeId()).toBe('/f/dns.zone.list');
  });

  it('a child opened through KeelNavigation joins the block of the active tab and a menu navigation starts its own', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await keel.openFunc({
      func: 'dns.record.list',
      url: '/f/dns.record.list',
      label: 'Records',
      icon: null,
      problem: null,
      tabs: [],
    });
    await settle();
    expect(groupOf('/f/dns.record.list')).toBeUndefined();

    await TestBed.inject(KeelNavigation).object(
      { screen: 'dns.zone.edit', params: { id: 'z1' } },
      'a.org',
    );
    await settle();
    expect(tab('/f/dns.zone.edit?id=z1')).toMatchObject({
      label: 'a.org',
      group: '/f/dns.record.list',
    });
    expect(tab('/f/dns.zone.edit?id=z1').parent).toBeUndefined();
  });

  it('a title replaces the function name of the active tab, a child included, and leaves a given label alone', async () => {
    const keel = workspace();
    await go('/f/dns.zone.create');
    expect(tab('/f/dns.zone.create').label).toBe('keel.shell.loading');
    keel.retitle('dns.zone.create', 'New zone');
    expect(tab('/f/dns.zone.create').label).toBe('New zone');

    await go('/f/dns.zone.list');
    keel.retitle('dns.zone.list', 'Other');
    expect(tab('/f/dns.zone.list').label).toBe('Zones');

    await TestBed.inject(KeelNavigation).screen({ screen: 'dns.record.create', params: {} });
    await settle();
    keel.retitle('dns.record.create', 'New record');
    expect(tab('/f/dns.record.create')).toMatchObject({
      label: 'New record',
      group: '/f/dns.zone.list',
    });
  });

  it('the heading of a failure gives way to the title once the screen of the tab loads', async () => {
    const keel = workspace();
    const url = '/f/dns.zone.create';
    await go(url);
    keel.retitle('dns.zone.create', 'Not found', true);
    expect(tab(url).label).toBe('Not found');

    await go('/f/dns.zone.list');
    await go(url);
    keel.retitle('dns.zone.create', 'New zone');
    expect(tab(url).label).toBe('New zone');
    keel.retitle('dns.zone.create', 'Other');
    expect(tab(url).label).toBe('New zone');

    await go('/f/dns.zone.list');
    keel.retitle('dns.zone.list', 'No access', true);
    expect(tab('/f/dns.zone.list').label).toBe('Zones');
  });

  it('a section that left the menu keeps its tab, which a turned off screen renames', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.create');
    payload.set(bootAs(ADMIN, [], []));
    keel.activate(tab('/dns/zones'));
    await settle();
    expect(ids()).toEqual(['/dns/zones', '/f/dns.record.create']);
    expect(tabs().activeId()).toBe('/dns/zones');

    keel.retitle('dns.zone.list', 'DNS', true);
    expect(tab('/dns/zones').label).toBe('Zones');
    keel.retitle('dns.zone.list', 'DNS', true, true);
    expect(tab('/dns/zones').label).toBe('DNS');
    keel.retitle('dns.zone.list', 'Zones');
    expect(tab('/dns/zones').label).toBe('Zones');
  });

  it('a tab left before its screen loaded still gets the title of its function', async () => {
    workspace();
    await settle();
    await go('/f/dns.zone.create');
    await go('/f/dns.zone.list');
    expect(tab('/f/dns.zone.create').label).toBe('keel.shell.loading');

    await answer('dns.zone.create', 'dns.zone.create.title');
    expect(tab('/f/dns.zone.create').label).toBe('Add a zone');
    expect(asked).toEqual(['dns.zone.create']);
  });

  it('the title of the screen wins over the title of the function in both orders', async () => {
    const keel = workspace();
    await go('/f/dns.zone.create');
    keel.retitle('dns.zone.create', 'New zone of a.org');
    await answer('dns.zone.create', 'dns.zone.create.title');
    expect(tab('/f/dns.zone.create').label).toBe('New zone of a.org');

    await go('/f/dns.record.create');
    await answer('dns.record.create', 'dns.zone.create.title');
    await go('/f/dns.zone.list');
    await go('/f/dns.record.create');
    keel.retitle('dns.record.create', 'New record of a.org');
    expect(tab('/f/dns.record.create').label).toBe('New record of a.org');
    keel.retitle('dns.record.create', 'Other');
    expect(tab('/f/dns.record.create').label).toBe('New record of a.org');
  });

  it('a refused descriptor keeps the heading of the failed screen, or the name without one', async () => {
    const keel = workspace();
    await go('/f/dns.zone.create');
    keel.retitle('dns.zone.create', 'No access', true);
    await refuse('dns.zone.create');
    expect(tab('/f/dns.zone.create').label).toBe('No access');

    await go('/f/dns.host.create');
    await go('/f/dns.zone.list');
    await refuse('dns.host.create');
    expect(tab('/f/dns.host.create').label).toBe('dns.host.create');

    await go('/f/dns.record.create');
    await go('/f/dns.zone.list');
    await refuse('dns.record.create');
    expect(tab('/f/dns.record.create').label).toBe('Records');
    await go('/f/dns.record.create');
    keel.retitle('dns.record.create', 'No access', true);
    expect(tab('/f/dns.record.create').label).toBe('No access');
  });

  it('a function without a title is named by its list, and by itself without one', async () => {
    workspace();
    await settle();
    await go('/f/dns.zone.get');
    await answerUntitled('dns.zone.get');
    expect(tab('/f/dns.zone.get').label).toBe('Zones');

    await go('/f/dns.host.get');
    await answerUntitled('dns.host.get');
    expect(tab('/f/dns.host.get').label).toBe('dns.host.get');
  });

  it('a list that heads a section gives the name of the section, one that is only a tab its own', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    workspace();
    await settle();
    await go('/f/dns.zone.get');
    await answerUntitled('dns.zone.get');
    expect(tab('/f/dns.zone.get').label).toBe('Zone section');

    await go('/f/dns.record.get');
    await answerUntitled('dns.record.get');
    expect(tab('/f/dns.record.get').label).toBe('Records');
  });

  it('a restored tab named by a function without a title, a view included, takes the name of its list', async () => {
    payload.set({ ...bootAs(ADMIN), views: ['dns.record.files'] });
    store(ADMIN, [
      { ...v1Tab('/f/dns.zone.get?id=z1'), label: 'dns.zone.get' },
      { ...v1Tab('/f/dns.record.files'), label: 'dns.record.files' },
    ]);
    workspace();
    await settle();
    expect(asked).toEqual(['dns.zone.get']);

    await answerUntitled('dns.zone.get');
    expect(
      tabs()
        .tabs()
        .map((item) => item.label),
    ).toEqual(['Zones', 'Records']);
  });

  it('restored tabs named by a function are repaired with one request for each function', async () => {
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 2,
        tabs: [
          v1Tab('/f/dns.zone.create?id=z1'),
          v1Tab('/f/dns.zone.create?id=z2'),
          { ...v1Tab('/f/dns.record.create'), label: 'New record of a.org' },
        ],
        active: null,
        lists: {},
      }),
    );
    workspace();
    await settle();
    expect(asked).toEqual(['dns.zone.create']);

    await answer('dns.zone.create', 'dns.zone.create.title');
    expect(
      tabs()
        .tabs()
        .map((item) => item.label),
    ).toEqual(['Add a zone', 'Add a zone', 'New record of a.org']);
  });

  it('closing the active tab moves to its neighbour and closing the last one moves to the root', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit?id=z1');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.edit?id=z1');

    keel.close(tab('/f/dns.zone.edit?id=z1'));
    await settle();
    expect(url()).toBe('/f/dns.record.list');

    keel.close(tab('/f/dns.record.list'));
    await settle();
    expect(url()).toBe('/f/dns.zone.list');

    keel.close(tab('/f/dns.zone.list'));
    await settle();
    expect(url()).toBe('/');
    expect(ids()).toEqual([]);
  });

  it('the twenty-first unpinned tab evicts the inactive one with the lowest lastActive together with its list state', async () => {
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    const keel = workspace();
    for (let page = 1; page <= 20; page++) {
      await go(`/f/dns.zone.list?page=${page}`);
    }
    keel.saveListState('/f/dns.zone.list?page=2', 'dns.zone.list', LIST);
    await go('/f/dns.zone.list?page=1');
    await go('/f/dns.zone.list?page=21');
    expect(ids()).toHaveLength(20);
    expect(ids()).toContain('/f/dns.zone.list?page=1');
    expect(ids()).not.toContain('/f/dns.zone.list?page=2');
    expect(keel.listState('/f/dns.zone.list?page=2', 'dns.zone.list')).toBeNull();
    expect(closedIds()).toEqual(['/f/dns.zone.list?page=2']);
  });

  it('equal tabs are told apart by their narrowing, and a tab with a name of its own is left alone', async () => {
    catalogue.set({ ...MESSAGES, 'keel.shell.menu.narrow_default': 'All but system' });
    await openPods('cluster=c1&ns=monitoring', 'cluster=c1');

    expect(detailsOfPods()).toEqual(['monitoring', 'All but system']);
    expect(
      workspace()
        .strip()
        .map((item) => item.detail),
    ).toEqual(['monitoring', 'All but system']);
    expect(tabs().tabs()[0]).not.toHaveProperty('detail');

    workspace().close(tab(SECOND_PODS));
    await settle();
    expect(workspace().details().size).toBe(0);
  });

  it('equal tabs of two clusters are told apart by the name of the cluster once it is known', async () => {
    await openPods('cluster=c1', 'cluster=c2');
    expect(workspace().wantedSwitchers()).toEqual(['kube.cluster.options']);

    TestBed.inject(KeelChoiceNames).learn('kube.cluster.options', [
      { value: 'c1', label: 'production' },
      { value: 'c2', label: 'staging' },
    ]);

    expect(detailsOfPods()).toEqual(['production', 'staging']);
  });

  it('equal tabs are numbered until a search or a filter tells them apart', async () => {
    await openPods('cluster=c1&ns=flux', 'cluster=c1&ns=flux');
    expect(detailsOfPods()).toEqual(['1', '2']);
    expect(workspace().wantedSwitchers()).toEqual([]);

    const filters = [{ key: 'state', value: 'failed' }];
    workspace().saveListState(SECOND_PODS, 'kube.pod.list', { ...LIST, search: '', filters });
    expect(detailsOfPods()).toEqual([undefined, 'failed']);

    workspace().saveListState(FIRST_PODS, 'kube.pod.list', { ...LIST, search: 'api' });
    expect(detailsOfPods()).toEqual(['\u201capi\u201d', undefined]);
  });

  it('a tab inside a block gets no detail and does not count as a repeated name', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.list', { id: 'z1' });

    expect(tabs().tabs()).toHaveLength(2);
    expect(workspace().details().size).toBe(0);
  });

  it('a closed tab says what tells it from the open one, never a bare number', async () => {
    await openPods('cluster=c1&ns=monitoring', 'cluster=c1&ns=flux');
    workspace().close(tab(SECOND_PODS));
    await settle();
    expect(workspace().closedTabs()).toMatchObject([{ detail: 'flux' }]);
  });

  it('a closed twin of an open tab gets no number for a detail', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.list?_tab=2');

    workspace().close(tab('/f/dns.zone.list?_tab=2'));
    await settle();

    expect(workspace().closedTabs()).toHaveLength(1);
    expect(workspace().closedTabs()[0]).not.toHaveProperty('detail');
  });

  it('a closed tab comes back to its place with its list state', async () => {
    const keel = workspace();
    const edit = '/f/dns.zone.edit?id=z1';
    await openTwoZones();
    keel.saveListState(edit, 'dns.zone.edit', LIST);

    keel.close(tab(edit));
    await settle();
    expect(keel.listState(edit, 'dns.zone.edit')).toBeNull();
    expect(keel.closedTabs()).toMatchObject([{ id: edit, label: 'Edit zone' }]);

    await expect(keel.restore(edit)).resolves.toBe(true);
    await settle();
    expect(ids()).toEqual(['/f/dns.zone.list', edit, '/f/dns.record.list']);
    expect(tabs().activeId()).toBe(edit);
    expect(url()).toBe(edit);
    expect(keel.listState(edit, 'dns.zone.edit')).toEqual(LIST);
    expect(keel.closedTabs()).toEqual([]);
  });

  it('a closed tab whose address is open again is gone to and forgotten', async () => {
    const keel = workspace();
    const edit = '/f/dns.zone.edit?id=z1';
    await openTwoZones();
    keel.close(tab(edit));
    await settle();
    await go(edit);
    await go('/f/dns.zone.list');

    await expect(keel.restore(edit)).resolves.toBe(true);
    await settle();
    expect(tabs().activeId()).toBe(edit);
    expect(ids()).toHaveLength(3);
    expect(keel.closedTabs()).toEqual([]);
  });

  it('closing the same address again lifts its record to the top', async () => {
    const keel = workspace();
    await openTwoZones();
    keel.close(tab('/f/dns.zone.edit?id=z1'));
    keel.close(tab('/f/dns.zone.list'));
    await settle();
    await go('/f/dns.zone.edit?id=z1');

    keel.close(tab('/f/dns.zone.edit?id=z1'));
    await settle();

    expect(closedIds()).toEqual(['/f/dns.zone.edit?id=z1', '/f/dns.zone.list']);
  });

  it('a tab replaced from the menu and a failed one are not remembered', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await choose('dns.record.list');
    expect(ids()).toEqual(['/f/dns.record.list']);
    expect(closedIds()).toEqual([]);

    workspace().retitle('dns.record.list', 'Not found', true, true);
    workspace().close(tab('/f/dns.record.list'));
    await settle();
    expect(closedIds()).toEqual([]);
  });

  it('a closed tab of a function that left the menu is not offered until it is back', async () => {
    const keel = workspace();
    await openTwoZones();
    keel.close(tab('/f/dns.record.list'));
    await settle();

    const [group] = MENU;
    const items = group.items.filter((item) => item.func !== 'dns.record.list');
    payload.set(bootAs(ADMIN, [], [{ ...group, items }]));
    await settle();
    expect(closedIds()).toEqual([]);
    await expect(keel.restore('/f/dns.record.list')).resolves.toBe(false);

    payload.set(bootAs(ADMIN));
    expect(closedIds()).toEqual(['/f/dns.record.list']);
  });

  it('closed tabs are stored for each principal', async () => {
    const keel = workspace();
    await openTwoZones();
    keel.close(tab('/f/dns.record.list'));
    await settle();
    await go('/login');

    payload.set(bootAs(OTHER));
    await settle();
    expect(closedIds()).toEqual([]);

    payload.set(bootAs(ADMIN));
    await settle();
    expect(closedIds()).toEqual(['/f/dns.record.list']);
  });

  it('closed records that do not parse are dropped and the tabs are kept', async () => {
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 2,
        tabs: [v1Tab('/f/dns.zone.list')],
        active: null,
        lists: {},
        closed: [{ tab: v1Tab('/f/dns.record.list'), before: null }, 'x'],
      }),
    );
    workspace();
    await settle();

    expect(ids()).toEqual(['/f/dns.zone.list']);
    expect(closedIds()).toEqual([]);
  });

  it('the state is stored under the key of the principal id', async () => {
    workspace();
    await go('/f/dns.zone.list');
    expect(storedIds(ADMIN)).toEqual(['/f/dns.zone.list']);

    await go('/login');
    payload.set(bootAs(OTHER));
    await settle();
    await go('/f/dns.record.list');
    expect(storedIds(OTHER)).toEqual(['/f/dns.record.list']);
    expect(storedIds(ADMIN)).toEqual(['/f/dns.zone.list']);
  });

  it.each([
    '{',
    JSON.stringify({ v: 3, tabs: [v1Tab('/f/dns.zone.list')], active: null, lists: {} }),
    JSON.stringify({
      v: 2,
      tabs: [v1Tab('/f/dns.zone.list'), v1Tab('/f/dns.zone.list')],
      active: null,
      lists: {},
    }),
    JSON.stringify({
      v: 2,
      tabs: [{ ...v1Tab('/f/dns.zone.list'), group: 7 }],
      active: null,
      lists: {},
    }),
    JSON.stringify({
      v: 2,
      tabs: [{ ...v1Tab('/f/dns.zone.list'), fixed: 'yes' }],
      active: null,
      lists: {},
    }),
  ])(
    'a stored state that does not parse or has another version gives an empty workspace (%s)',
    async (raw) => {
      localStorage.setItem(KEY(ADMIN), raw);
      workspace();
      await settle();
      expect(ids()).toEqual([]);
    },
  );

  it('a restored tab keeps its loading label until the catalogue arrives and is asked for once', async () => {
    store(ADMIN, [titledTab('dns.zone.create', 'Loading', 'loading')]);
    lang.set(null);
    workspace();
    await settle();
    expect(tab('/f/dns.zone.create').label).toBe('Loading');
    expect(asked).toEqual([]);

    lang.set('en');
    await settle();
    expect(tab('/f/dns.zone.create').label).toBe('Loading');
    expect(asked).toEqual(['dns.zone.create']);

    await answer('dns.zone.create', 'dns.zone.create.title');
    expect(tab('/f/dns.zone.create').label).toBe('Add a zone');

    lang.set('ru');
    await settle();
    expect(asked).toEqual(['dns.zone.create']);
  });

  it('a tab saved with a translation key as its title is translated on restore without a request', async () => {
    store(ADMIN, [titledTab('dns.zone.create', 'dns.zone.create.title', 'title')]);
    store(OTHER, [
      titledTab('dns.zone.edit', 'dns.zone.edit.title', 'title'),
      titledTab('dns.record.list', 'Records of a.org', 'title'),
    ]);
    lang.set(null);
    workspace();
    await settle();

    lang.set('en');
    await settle();
    expect(tab('/f/dns.zone.create').label).toBe('Add a zone');

    payload.set(bootAs(OTHER));
    await settle();
    expect(
      tabs()
        .tabs()
        .map((item) => item.label),
    ).toEqual(['Edit zone', 'Records of a.org']);
    expect(asked).toEqual([]);
  });

  it('a tab saved under the key of its menu item takes its words once the catalogue has them', async () => {
    store(ADMIN, [titledTab('dns.zone.list', 'dns.zone.list.title', undefined)]);
    lang.set(null);
    workspace();
    await settle();
    expect(tab('/f/dns.zone.list').label).toBe('dns.zone.list.title');

    lang.set('en');
    await settle();
    expect(tab('/f/dns.zone.list').label).toBe('Zones');
    expect(asked).toEqual([]);
  });

  it('a restore makes the tab of the current url active', async () => {
    const stored = (id: string, func: string) => ({
      id,
      label: func,
      data: { url: id, func, lastActive: 1 },
    });
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 1,
        tabs: [
          stored('/f/dns.zone.list', 'dns.zone.list'),
          stored('/f/dns.zone.edit?id=z1', 'dns.zone.edit'),
        ],
        active: '/f/dns.zone.list',
        lists: {},
      }),
    );
    await TestBed.inject(Router).navigateByUrl('/f/dns.zone.edit?id=z1');
    workspace();
    await settle();
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.edit?id=z1']);
    expect(tabs().activeId()).toBe('/f/dns.zone.edit?id=z1');
  });

  it('the home tab is fixed on the root with a dashboard and survives closing all', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    const keel = workspace();
    await go('/');
    await go('/f/dns.zone.list');
    expect(ids()).toEqual(['home', '/f/dns.zone.list']);
    expect(tab('home')).toMatchObject({
      label: 'Overview',
      fixed: true,
      icon: 'house',
    });
    expect(tab('home').pinned).toBeUndefined();

    keel.closeAll();
    await settle();
    expect(ids()).toEqual(['home']);
    expect(url()).toBe('/');
  });

  it('the overview tab takes its words when the catalogue arrives and with the language', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    lang.set(null);
    workspace();
    await go('/');
    expect(tab('home').label).toBe('keel.shell.home.title');

    lang.set('en');
    await settle();
    expect(tab('home').label).toBe('Overview');

    catalogue.set({ ...MESSAGES, 'keel.shell.home.title': 'Обзор' });
    lang.set('ru');
    await settle();
    expect(tab('home').label).toBe('Обзор');
  });

  it('a function of a section opens the tab of the section under its name, and its siblings stay in it', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit');
    expect(ids()).toEqual(['/dns/zones']);
    expect(tab('/dns/zones')).toMatchObject({
      label: 'Edit zone',
      data: { url: '/f/dns.zone.edit', func: 'dns.zone.edit' },
    });
    expect(tabs().activeId()).toBe('/dns/zones');
  });

  it('a section tab takes the name and icon of the entry open in it, Back and Forward included', async () => {
    const items = SECTIONED.flatMap((group) => group.items).map((section) => ({
      ...section,
      icon: 'globe',
      children: (section.children ?? []).map((child) =>
        child.func === 'dns.record.list' ? { ...child, icon: 'database' } : child,
      ),
    }));
    payload.set(
      bootAs(
        ADMIN,
        [],
        SECTIONED.map((group) => ({ ...group, items })),
      ),
    );
    workspace();
    TestBed.inject(Router).setUpLocationChangeListener();
    const shown = (): unknown[] => [ids(), tab('/dns/zones').label, tab('/dns/zones').icon];
    await go('/f/dns.zone.list');
    expect(shown()).toEqual([['/dns/zones'], 'Zones', 'globe']);
    await go('/f/dns.record.list');
    expect(shown()).toEqual([['/dns/zones'], 'Records', 'database']);

    await travel(-1);
    expect(shown()).toEqual([['/dns/zones'], 'Zones', 'globe']);
    await travel(1);
    expect(shown()).toEqual([['/dns/zones'], 'Records', 'database']);
  });

  it('a name given by a screen and its mark stay with the function and go with another one', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.list');
    keel.retitle('dns.zone.list', 'DNS', true, true);
    await go('/f/dns.zone.list?page=2');
    expect(tab('/dns/zones').label).toBe('DNS');
    expect(tab('/dns/zones').data).toMatchObject({ failed: true });

    await go('/f/dns.zone.edit');
    expect(tab('/dns/zones').label).toBe('Edit zone');
    expect(tab('/dns/zones').data).not.toHaveProperty('failed');
  });

  it('a section tab saved under the name of its section takes the name of its entry unless it failed', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const saved = (id: string, screen: string, failed?: boolean): PhxTab => ({
      id,
      label: 'Zone section',
      data: { url: `/f/${screen}`, func: screen, lastActive: 1, failed },
    });
    store(ADMIN, [
      saved('/dns/zones', 'dns.zone.edit'),
      saved('/dns/zones?_tab=2', 'dns.record.list'),
      saved('/dns/zones?_tab=3', 'dns.zone.list', true),
      { ...v1Tab('/f/dns.zone.get?id=z1'), label: 'a.org' },
    ]);
    workspace();
    await settle();
    expect(
      tabs()
        .tabs()
        .map((item) => item.label),
    ).toEqual(['Edit zone', 'Records', 'Zone section', 'a.org']);
  });

  it('the id of a section tab is the section path whatever the query of its screens', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    workspace();
    await go('/f/dns.zone.list?b=2&a=1&selected=z9');
    await go('/f/dns.zone.edit?id=z1');
    expect(ids()).toEqual(['/dns/zones']);
    expect(tabs().activeId()).toBe('/dns/zones');
  });

  it('two screens of one section keep their list states apart, and closing the section tab clears both', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    const id = '/dns/zones';
    await go('/f/dns.zone.list');
    keel.saveListState(id, 'dns.zone.list', { ...LIST, search: 'bob' });
    await go('/f/dns.zone.edit');
    keel.saveListState(id, 'dns.zone.edit', { ...LIST, search: 'ann' });
    expect(keel.listState(id, 'dns.zone.list')?.search).toBe('bob');
    expect(keel.listState(id, 'dns.zone.edit')?.search).toBe('ann');

    keel.close(tab(id));
    expect(keel.listState(id, 'dns.zone.list')).toBeNull();
    expect(keel.listState(id, 'dns.zone.edit')).toBeNull();
  });

  it('names the list of a section that grows apart for each value of the parameter', () => {
    const [group] = SECTIONED;
    const [section] = group.items;
    const growth = { func: 'dns.kind.options', to: 'dns.object.list', param: 'kind' };
    const grown = { path: 'dns/zones/kinds', label: 'dns.kinds', func: 'dns.zone.list', growth };
    const items = [{ ...section, children: [...(section.children ?? []), grown] }];
    payload.set(bootAs(ADMIN, [], [{ ...group, items }]));
    const keel = workspace();

    expect(keel.listName('dns.object.list', { kind: 'a|b', cluster: 'c1' })).toBe(
      'dns.object.list:a%7Cb',
    );
    expect(keel.listName('dns.zone.list', { kind: 'zones' })).toBe('dns.zone.list:zones');
    expect(keel.listName('dns.zone.list', { cluster: 'c1' })).toBe('dns.zone.list');
    expect(keel.listName('note.list', { kind: 'zones' })).toBe('note.list');
  });

  it('a click on a section in the menu opens its first tab while its open tab stays the only one', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit');
    const [section] = menuEntries(
      SECTIONED.flatMap((group) => group.items),
      (key) => key,
    );
    if (section === undefined) {
      throw new Error('no section entry');
    }
    await keel.openFunc(section);
    await settle();
    expect(ids()).toEqual(['/dns/zones']);
    expect(tabs().activeId()).toBe('/dns/zones');
    expect(url()).toBe('/f/dns.zone.list');
  });

  it('a click on a section in the menu keeps the address of its first tab when that tab is open', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.list?selected=z9');
    const [section] = menuEntries(
      SECTIONED.flatMap((group) => group.items),
      (key) => key,
    );
    if (section === undefined) {
      throw new Error('no section entry');
    }
    await keel.openFunc(section);
    await settle();
    expect(ids()).toEqual(['/dns/zones']);
    expect(url()).toBe('/f/dns.zone.list?selected=z9');
  });

  it('leaving a child closes it and returns to the tab that opened it at its stored url, which is stored with the tab', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list?page=2');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list?page=2');
    await TestBed.inject(KeelNavigation).screen({ screen: 'dns.zone.edit', params: { id: 'z1' } });
    await settle();
    expect(tab('/f/dns.zone.edit?id=z1').data).toMatchObject({ opener: '/f/dns.zone.list?page=2' });
    expect(storedTabs(ADMIN)[1]?.data).toMatchObject({ opener: '/f/dns.zone.list?page=2' });
    expect(keel.canLeave()).toBe(true);

    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(url()).toBe('/f/dns.zone.list?page=2');
    expect(ids()).toEqual(['/f/dns.zone.list?page=2', '/f/dns.record.list']);
    expect(TestBed.inject(Router).lastSuccessfulNavigation()?.extras.state).toEqual({
      keelReturn: true,
    });
  });

  it('replacing a child with the screen that opened it leaves one tab for that screen', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });

    await TestBed.inject(KeelNavigation).replace({ screen: 'dns.zone.list', params: {} });
    await settle();
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list']);
    expect(tabs().activeId()).toBe('/f/dns.zone.list');
  });

  it('leaving a child whose opener is closed behaves as closing it and a stored opener survives a restore', async () => {
    const keel = workspace();
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    await TestBed.inject(KeelNavigation).screen({ screen: 'dns.zone.edit', params: { id: 'z1' } });
    await settle();
    tabs().close('/f/dns.zone.list');
    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(url()).toBe('/f/dns.record.list');
    expect(ids()).toEqual(['/f/dns.record.list']);
  });

  it('a stored opener is read back and leaving goes to it', async () => {
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 1,
        tabs: [
          {
            id: '/f/dns.zone.list',
            label: 'Zones',
            data: { url: '/f/dns.zone.list', func: 'dns.zone.list', lastActive: 1 },
          },
          {
            id: '/f/dns.record.list',
            label: 'Records',
            data: { url: '/f/dns.record.list', func: 'dns.record.list', lastActive: 2 },
          },
          {
            id: '/f/dns.zone.edit?id=z1',
            label: 'Edit zone',
            data: {
              url: '/f/dns.zone.edit?id=z1',
              func: 'dns.zone.edit',
              lastActive: 3,
              opener: '/f/dns.zone.list',
            },
          },
        ],
        active: '/f/dns.zone.edit?id=z1',
        lists: {},
      }),
    );
    await TestBed.inject(Router).navigateByUrl('/f/dns.zone.edit?id=z1');
    const keel = workspace();
    await settle();
    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(url()).toBe('/f/dns.zone.list');
  });

  it('a tab of a menu section has the icon of its entry, a child has none and home keeps its own', async () => {
    const iconed: BootMenuGroup[] = [
      {
        id: 'dns',
        label: 'dns.group',
        icon: 'globe',
        items: [
          { path: 'zones', label: 'dns.zone.list.title', func: 'dns.zone.list', icon: 'globe' },
          { path: 'edit', label: 'dns.zone.edit.title', func: 'dns.zone.edit', icon: 'database' },
          { path: 'records', label: 'dns.record.list.title', func: 'dns.record.list' },
        ],
      },
    ];
    payload.set(bootAs(ADMIN, WIDGETS, iconed));
    workspace();
    await go('/');
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.record.list');
    expect(
      tabs()
        .tabs()
        .map((item) => item.icon),
    ).toEqual(['house', 'globe', undefined, undefined]);
  });

  it('tabs stored by an older version take their icons from the menu when they are read', async () => {
    const iconed: BootMenuGroup[] = [
      {
        id: 'dns',
        label: 'dns.group',
        icon: 'globe',
        items: [
          { path: 'zones', label: 'dns.zone.list.title', func: 'dns.zone.list', icon: 'globe' },
          { path: 'edit', label: 'dns.zone.edit.title', func: 'dns.zone.edit', icon: 'database' },
        ],
      },
    ];
    payload.set(bootAs(ADMIN, [], iconed));
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 1,
        tabs: [
          v1Tab('/f/dns.zone.list'),
          v1Tab('/f/dns.zone.edit?id=z1', 2, '/f/dns.zone.list', 'Zones'),
        ],
        active: null,
        lists: {},
      }),
    );
    await TestBed.inject(Router).navigateByUrl('/f/dns.zone.list');
    workspace();
    await settle();
    expect(
      tabs()
        .tabs()
        .map((item) => item.icon),
    ).toEqual(['globe', undefined]);
  });

  it('a screen opened from the home tab stands alone with its icon and leads back to it', async () => {
    const iconed: BootMenuGroup[] = [
      {
        id: 'dns',
        label: 'dns.group',
        icon: 'globe',
        items: [
          { path: 'zones', label: 'dns.zone.list.title', func: 'dns.zone.list', icon: 'globe' },
        ],
      },
    ];
    payload.set(bootAs(ADMIN, WIDGETS, iconed));
    const keel = workspace();
    await go('/');
    await open('dns.zone.list');
    await go('/');
    await open('dns.zone.edit', { id: 'z1' });
    expect(groups()).toEqual([
      ['home', undefined],
      ['/f/dns.zone.list', undefined],
      ['/f/dns.zone.edit?id=z1', undefined],
    ]);
    expect(tab('/f/dns.zone.list')).toMatchObject({ icon: 'globe', data: { opener: 'home' } });

    await go('/f/dns.zone.list');
    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(url()).toBe('/');
    expect(ids()).toEqual(['home', '/f/dns.zone.edit?id=z1']);
  });

  it('a second screen opened from a tab replaces its child in place and drops what was behind it', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    keel.saveListState('/f/dns.zone.edit?id=z1', 'dns.zone.edit', LIST);
    await open('dns.record.edit', { id: 'r1' });
    const block = '/f/dns.zone.list';
    expect(groups()).toEqual([
      ['/f/dns.zone.list', block],
      ['/f/dns.zone.edit?id=z1', block],
      ['/f/dns.record.edit?id=r1', block],
      ['/f/dns.record.list', undefined],
    ]);

    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z2' });
    expect(groups()).toEqual([
      ['/f/dns.zone.list', block],
      ['/f/dns.zone.edit?id=z2', block],
      ['/f/dns.record.list', undefined],
    ]);
    expect(keel.listState('/f/dns.zone.edit?id=z1', 'dns.zone.edit')).toBeNull();
    expect(tabs().activeId()).toBe('/f/dns.zone.edit?id=z2');
  });

  it('closing a tab of a chain closes what is behind it and goes to the tab before it', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await open('dns.record.edit', { id: 'r1' });
    await go('/f/dns.record.list');
    await go('/f/dns.record.edit?id=r1');

    keel.close(tab('/f/dns.zone.edit?id=z1'));
    await settle();
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);
    expect(url()).toBe('/f/dns.zone.list');

    await open('dns.zone.edit', { id: 'z1' });
    keel.close(tab('/f/dns.zone.list'));
    await settle();
    expect(ids()).toEqual(['/f/dns.record.list']);
    expect(url()).toBe('/f/dns.record.list');
  });

  it('closing a block that is not on screen leaves the screen where it is', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.record.list');

    keel.close(tab('/f/dns.zone.list'));
    await settle();
    expect(ids()).toEqual(['/f/dns.record.list']);
    expect(url()).toBe('/f/dns.record.list');
  });

  it('a page opened from a pinned tab stands beside it and close all keeps the pinned tab alone', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    const keel = workspace();
    await go('/');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    keel.pin({ tab: tab('/f/dns.zone.list'), pinned: true });
    await open('dns.zone.edit', { id: 'z1' });
    expect(groups()).toEqual([
      ['home', undefined],
      ['/f/dns.zone.list', '/f/dns.zone.list'],
      ['/f/dns.zone.edit?id=z1', '/f/dns.zone.list'],
      ['/f/dns.record.list', undefined],
    ]);
    expect(storedTabs(ADMIN).map((item) => item.pinned)).toEqual([
      undefined,
      true,
      undefined,
      undefined,
    ]);

    keel.closeAll();
    await settle();
    expect(ids()).toEqual(['home', '/f/dns.zone.list']);
    expect(url()).toBe('/');
  });

  it('the limit passes over a pinned block and counts only the tabs outside it', async () => {
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    const keel = workspace();
    await go('/f/dns.zone.list?page=1');
    await open('dns.zone.edit', { id: 'z1' });
    keel.pin({ tab: tab('/f/dns.zone.list?page=1'), pinned: true });
    for (let page = 2; page <= 22; page++) {
      await go(`/f/dns.zone.list?page=${page}`);
    }
    expect(ids()).toHaveLength(22);
    expect(ids().slice(0, 2)).toEqual(['/f/dns.zone.list?page=1', '/f/dns.zone.edit?id=z1']);
    expect(ids()).not.toContain('/f/dns.zone.list?page=2');
  });

  it('a stored home that was pinned comes back fixed and a pin stays on the first tab of a block', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    const group = '/f/dns.zone.list';
    store(ADMIN, [
      { ...v1Tab('/f/dns.record.list'), fixed: true },
      {
        id: 'home',
        label: 'Overview',
        pinned: true,
        data: { url: '/', func: null, lastActive: 1 },
      },
      { ...v1Tab(group), group, pinned: true },
      { ...v1Tab('/f/dns.zone.edit?id=z1'), group, pinned: true },
    ]);
    workspace();
    await settle();
    expect(
      tabs()
        .tabs()
        .map(({ id, pinned, fixed }) => [id, pinned, fixed]),
    ).toEqual([
      ['/f/dns.record.list', undefined, undefined],
      ['home', undefined, true],
      [group, true, undefined],
      ['/f/dns.zone.edit?id=z1', undefined, undefined],
    ]);
  });

  it('close others keeps the block of the tab and close all keeps only the pinned', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    const keel = workspace();
    await go('/');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.record.list');

    keel.closeOthers(tab('/f/dns.zone.edit?id=z1'));
    await settle();
    expect(ids()).toEqual(['home', '/f/dns.zone.list', '/f/dns.zone.edit?id=z1']);
    expect(url()).toBe('/f/dns.zone.edit?id=z1');

    keel.closeAll();
    await settle();
    expect(ids()).toEqual(['home']);
  });

  it('the limit counts tabs and frees room by closing the block unused longest, not the active one', async () => {
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    const keel = workspace();
    await go('/f/dns.record.list');
    await open('dns.record.edit', { id: 'r1' });
    await go('/f/dns.zone.list?page=1');
    await open('dns.zone.edit', { id: 'z1' });
    keel.saveListState('/f/dns.zone.edit?id=z1', 'dns.zone.edit', LIST);
    await go('/f/dns.record.list');
    for (let page = 2; page <= 17; page++) {
      await go(`/f/dns.zone.list?page=${page}`);
    }
    expect(ids()).toHaveLength(20);

    await go('/f/dns.zone.list?page=18');
    expect(ids()).toHaveLength(19);
    expect(ids()).not.toContain('/f/dns.zone.list?page=1');
    expect(ids()).not.toContain('/f/dns.zone.edit?id=z1');
    expect(ids()).toContain('/f/dns.record.edit?id=r1');
    expect(keel.listState('/f/dns.zone.edit?id=z1', 'dns.zone.edit')).toBeNull();
  });

  it('a screen that is already open is activated where it stands and replaces no child', async () => {
    workspace();
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    const before = groups();

    await open('dns.record.list');
    expect(groups()).toEqual(before);
    expect(tabs().activeId()).toBe('/f/dns.record.list');
  });

  it('a new tab of a section stands behind the active block with the smallest free number', async () => {
    const keel = workspace();
    const zones = entryOf(MENU, 'dns.zone.list');
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');

    await keel.openInNewTab(zones);
    await settle();
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
    await keel.openInNewTab(zones);
    await settle();
    expect(ids()).toEqual([
      '/f/dns.zone.list',
      '/f/dns.zone.edit?id=z1',
      '/f/dns.zone.list?_tab=2',
      '/f/dns.zone.list?_tab=3',
      '/f/dns.record.list',
    ]);
    expect(groupOf('/f/dns.zone.list?_tab=2')).toBeUndefined();

    keel.close(tab('/f/dns.zone.list?_tab=2'));
    await keel.openInNewTab(zones);
    await settle();
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
  });

  it('a menu item stays on the current tab of its entry and takes over any other one', async () => {
    workspace();
    const zones = entryOf(MENU, 'dns.zone.list');
    await go('/f/dns.zone.list');
    await workspace().openInNewTab(zones);
    await settle();

    await choose('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
    await go('/f/dns.zone.list');
    await choose('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.list?_tab=2']);

    await go('/f/dns.record.list');
    await choose('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list?_tab=3');
    expect(ids()).toEqual([
      '/f/dns.zone.list',
      '/f/dns.zone.list?_tab=2',
      '/f/dns.zone.list?_tab=3',
    ]);
  });

  it('a menu item puts its tab where the current one stood and does not jump to an open one', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit?id=z1');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.edit?id=z1');
    keel.saveListState('/f/dns.zone.edit?id=z1', 'dns.zone.edit', LIST);

    await choose('dns.record.list');
    expect(url()).toBe('/f/dns.record.list?_tab=2');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list?_tab=2', '/f/dns.record.list']);
    expect(tabs().activeId()).toBe('/f/dns.record.list?_tab=2');
    expect(keel.listState('/f/dns.zone.edit?id=z1', 'dns.zone.edit')).toBeNull();
  });

  it('a menu item closes the current child and what is behind it, and leaves the parent', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await open('dns.record.edit', { id: 'r1' });
    await go('/f/dns.zone.edit?id=z1');

    await choose('dns.record.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);
    expect(groupOf('/f/dns.record.list')).toBeUndefined();

    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.zone.list');
    await choose('dns.zone.create');
    expect(ids()).toEqual(['/f/dns.zone.create', '/f/dns.record.list']);
  });

  it('a menu item of the block that holds the current child goes back to it and closes nothing', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });

    await choose('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.edit?id=z1']);
  });

  it('a menu item on the home screen takes over the tab used last', async () => {
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    payload.set(bootAs(ADMIN, WIDGETS));
    workspace();
    await go('/');
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit?id=z1');
    await go('/f/dns.zone.list');
    await go('/');

    await choose('dns.record.list');
    expect(ids()).toEqual(['home', '/f/dns.record.list', '/f/dns.zone.edit?id=z1']);
  });

  it('a pinned tab keeps its own entry and another one adds a tab when there is no other', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    keel.pin({ tab: tab('/f/dns.zone.list'), pinned: true });

    await choose('dns.record.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);

    await go('/f/dns.zone.list');
    await choose('dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);
    expect(url()).toBe('/f/dns.zone.list');
  });

  it('a menu item of the block of the current child goes to the tab of that block', async () => {
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    const keel = workspace();
    await go('/f/dns.zone.list');
    await keel.openInNewTab(entryOf(MENU, 'dns.zone.list'));
    await settle();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit', { id: 'z1' });
    await go('/f/dns.zone.list?_tab=2');
    await go('/f/dns.zone.edit?id=z1');

    await choose('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual([
      '/f/dns.zone.list',
      '/f/dns.zone.edit?id=z1',
      '/f/dns.zone.list?_tab=2',
    ]);
  });

  it('a menu item whose screen is refused or redirected closes nothing', async () => {
    const router = TestBed.inject(Router);
    router.resetConfig([
      { path: 'f/dns.record.list', canActivate: [() => false], children: [] },
      {
        path: 'f/dns.zone.create',
        canActivate: [() => router.parseUrl('/f/dns.zone.edit')],
        children: [],
      },
      ...ROUTES,
    ]);
    workspace();
    await go('/f/dns.zone.list');

    await choose('dns.record.list');
    expect(ids()).toEqual(['/f/dns.zone.list']);

    await choose('dns.zone.create');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.edit']);
  });

  it('a second menu item chosen while the first is loading takes over the same tab', async () => {
    const waiting = holdScreen('dns.record.list');
    const keel = workspace();
    await go('/f/dns.zone.list');

    const first = keel.openFunc(entryOf(MENU, 'dns.record.list'));
    await settle();
    expect(waiting).toHaveLength(1);
    await choose('dns.zone.create');

    expect(await first).toBe(false);
    expect(ids()).toEqual(['/f/dns.zone.create']);
  });

  it('a menu item clicked twice in a row takes over one tab', async () => {
    const waiting = holdScreen('dns.record.list');
    const keel = workspace();
    await go('/f/dns.zone.list');

    const first = keel.openFunc(entryOf(MENU, 'dns.record.list'));
    const second = keel.openFunc(entryOf(MENU, 'dns.record.list'));
    await settle();
    for (const release of waiting) {
      release(true);
    }
    await settle();

    expect(await first).toBe(false);
    expect(await second).toBe(true);
    expect(ids()).toEqual(['/f/dns.record.list']);
  });

  it('a navigation elsewhere over a loading menu item closes nothing', async () => {
    const waiting = holdScreen('dns.record.list');
    const keel = workspace();
    await go('/f/dns.zone.list');

    const first = keel.openFunc(entryOf(MENU, 'dns.record.list'));
    await settle();
    expect(waiting).toHaveLength(1);
    await go('/f/dns.zone.edit?id=z1');

    expect(await first).toBe(false);
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.zone.edit?id=z1']);
  });

  it('Back and Forward to an address whose tab is gone take over the current tab', async () => {
    workspace();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go('/f/dns.zone.list');
    await choose('dns.record.list');
    expect(ids()).toEqual(['/f/dns.record.list']);

    await travel(-1);
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list']);

    await travel(1);
    expect(url()).toBe('/f/dns.record.list');
    expect(ids()).toEqual(['/f/dns.record.list']);
  });

  it('Back to an address whose tab is open goes to that tab', async () => {
    workspace();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.list');

    await travel(-1);
    expect(tabs().activeId()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);
  });

  it('a tab that is taken over does not count against the limit', async () => {
    workspace();
    for (let page = 1; page <= 20; page++) {
      await go(`/f/dns.zone.list?page=${page}`);
    }

    await choose('dns.record.list');
    expect(ids()).toHaveLength(20);
    expect(ids()).toContain('/f/dns.zone.list?page=1');
    expect(ids()).not.toContain('/f/dns.zone.list?page=20');
  });

  it('an entry opened again goes to its tab and takes over none', async () => {
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.list');

    await keel.reopen(entryOf(MENU, 'dns.zone.list'));
    await settle();
    expect(tabs().activeId()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual(['/f/dns.zone.list', '/f/dns.record.list']);
  });

  it('the number of a section tab stays while the user moves inside the section', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    const section = entryOf(SECTIONED, 'dns.zone.list');
    await go('/f/dns.zone.list');
    await keel.openInNewTab(section);
    await settle();
    expect(ids()).toEqual(['/dns/zones', '/dns/zones?_tab=2']);

    await go(keel.address('/f/dns.zone.edit'));
    expect(url()).toBe('/f/dns.zone.edit?_tab=2');
    await open('dns.record.list');
    expect(url()).toBe('/f/dns.record.list?_tab=2');
    await open('dns.record.edit', { id: 'r1' });
    await open('dns.zone.list');
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
    expect(tabs().activeId()).toBe('/dns/zones?_tab=2');

    await go('/f/dns.zone.edit');
    await keel.openFunc(section);
    await settle();
    expect(url()).toBe('/f/dns.zone.list');
  });

  it('a malformed number of a tab in the address does not make another tab', async () => {
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.list?_tab=1');
    await go('/f/dns.zone.list?_tab=02');
    await go('/f/dns.zone.list?_tab=x');
    expect(ids()).toEqual(['/f/dns.zone.list']);
  });

  it('a version 1 state joins a tab with a parent to its opener and drops the word of one without', async () => {
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 1,
        tabs: [
          v1Tab('/f/dns.zone.list', 1),
          v1Tab('/f/dns.record.list', 2),
          v1Tab('/f/dns.zone.edit?id=z1', 3, '/f/dns.zone.list', 'Zones'),
          v1Tab('/f/dns.zone.edit?id=z2', 4, '/f/dns.zone.list', 'Zones'),
          v1Tab('/f/dns.record.edit?id=r1', 5, '/f/dns.zone.edit?id=z2', 'z2'),
          v1Tab('/f/dns.record.edit?id=r2', 6, '/f/dns.gone', 'Gone'),
          {
            id: 'home',
            label: 'Overview',
            pinned: true,
            data: { url: '/', func: null, lastActive: 1 },
          },
          v1Tab('/f/dns.zone.edit?id=z3', 7, 'home', 'Overview'),
        ],
        active: null,
        lists: { '/f/dns.zone.edit?id=z1|dns.zone.edit': LIST },
      }),
    );
    await TestBed.inject(Router).navigateByUrl('/f/dns.zone.list');
    const keel = workspace();
    await settle();
    const block = '/f/dns.zone.list';
    expect(groups()).toEqual([
      ['/f/dns.zone.list', block],
      ['/f/dns.zone.edit?id=z2', block],
      ['/f/dns.record.edit?id=r1', block],
      ['/f/dns.record.list', undefined],
      ['/f/dns.zone.edit?id=z1', undefined],
      ['/f/dns.record.edit?id=r2', undefined],
      ['home', undefined],
      ['/f/dns.zone.edit?id=z3', undefined],
    ]);
    expect(
      tabs()
        .tabs()
        .filter((item) => item.parent !== undefined),
    ).toEqual([]);
    expect(keel.listState('/f/dns.zone.edit?id=z1', 'dns.zone.edit')).toEqual(LIST);
    expect(storedTabs(ADMIN).map((item) => item.id)).toEqual(ids());
    expect(JSON.parse(localStorage.getItem(KEY(ADMIN)) ?? '{}').v).toBe(2);
  });

  it('an entry deep in a branch has a tab of its own and keeps the address only with its value', async () => {
    payload.set(bootAs(ADMIN, [], DEEP));
    const keel = workspace();
    await go('/f/kube.pod.list?cluster=c1&page=2');
    expect(ids()).toEqual(['/kube/resources/kube.pod.list']);
    const [section] = menuEntries(
      DEEP.flatMap((group) => group.items),
      (key) => key,
    );
    if (section === undefined) {
      throw new Error('no section entry');
    }

    await keel.openFunc({ ...section, url: '/f/kube.pod.list?cluster=c1' });
    await settle();
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&page=2');

    await keel.openFunc({ ...section, url: '/f/kube.pod.list?cluster=c2' });
    await settle();
    expect(url()).toBe('/f/kube.pod.list?cluster=c2');
    expect(ids()).toEqual(['/kube/resources/kube.pod.list']);
  });

  it('a screen opened from another place lands in the tab of its entry of a section with its own menu', async () => {
    payload.set(bootAs(ADMIN, WIDGETS, PRODUCT));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/');
    await open('dns.record.list');
    expect(ids()).toEqual(['home', '/dns/zones/dns.zone.list', '/dns/zones/dns.record.list']);
    expect(tabs().activeId()).toBe('/dns/zones/dns.record.list');
    expect(url()).toBe('/f/dns.record.list');
    expect(keel.canLeave()).toBe(false);
  });

  it('a section without its own menu replaces its screen in place', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await open('dns.zone.edit');
    expect(ids()).toEqual(['/dns/zones']);
    expect(url()).toBe('/f/dns.zone.edit');
    expect(keel.canLeave()).toBe(false);
  });

  it('a screen of the product opened from inside it is a child, which the menu takes over', async () => {
    payload.set(bootAs(ADMIN, [], PRODUCT));
    const keel = workspace();
    const list = '/dns/zones/dns.zone.list';
    const edit = '/dns/zones/dns.zone.edit';
    await go('/f/dns.zone.list');
    await open('dns.zone.edit');
    expect(ids()).toEqual([list, '/f/dns.zone.edit']);
    expect(groupOf('/f/dns.zone.edit')).toBe(list);
    expect(keel.canLeave()).toBe(true);

    await choose('dns.zone.edit');
    expect(ids()).toEqual([list, edit]);
    expect(groupOf(edit)).toBeUndefined();
    expect(tabs().activeId()).toBe(edit);
    expect(url()).toBe('/f/dns.zone.edit');
    expect(keel.canLeave()).toBe(false);

    await keel.activate(tab(list));
    await open('dns.zone.edit');
    expect(tabs().activeId()).toBe('/f/dns.zone.edit');
    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(tabs().activeId()).toBe(list);
    expect(ids()).toEqual([list, edit]);
  });

  it('a section screen and a pinned tab cannot be left', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    const keel = workspace();
    await go('/f/dns.zone.edit');
    expect(keel.canLeave()).toBe(false);
    expect(keel.leaveChild()).toBe(false);
    expect(ids()).toEqual(['/dns/zones']);
    expect(url()).toBe('/f/dns.zone.edit');
  });
});

const TWO: BootMenuGroup[] = [
  {
    id: 'dns',
    product: 'dns',
    label: 'dns.group',
    icon: 'globe',
    items: [
      {
        path: 'dns/zones',
        label: 'dns.zones.section',
        func: 'dns.zone.list',
        icon: 'network',
        own_menu: true,
        children: [
          { path: 'dns/zones/list', label: 'dns.zone.list.title', func: 'dns.zone.list' },
          {
            path: 'dns/zones/records',
            label: 'dns.record.list.title',
            func: 'dns.record.list',
            icon: 'database',
          },
        ],
      },
    ],
  },
  {
    id: 'kube',
    product: 'kube',
    label: 'kube.group',
    icon: 'ship-wheel',
    items: [
      {
        path: 'kube/resources',
        label: 'kube.section',
        func: 'kube.pod.list',
        own_menu: true,
        children: [
          { path: 'kube/resources/pods', label: 'kube.pod.list.title', func: 'kube.pod.list' },
          { path: 'kube/resources/nodes', label: 'kube.node.list.title', func: 'kube.node.list' },
        ],
      },
    ],
  },
];

const ZONES_TAB = '/dns/zones/dns.zone.list';
const RECORDS_TAB = '/dns/zones/dns.record.list';
const PODS_TAB = '/kube/resources/kube.pod.list';
const DNS_AREA = 'dns/zones';
const KUBE_AREA = 'kube/resources';

function areas(): KeelTabAreas {
  return TestBed.inject(KeelTabAreas);
}

function stripIds(): string[] {
  return areas()
    .strip()
    .map((item) => item.id);
}

function otherIds(): [string, string[]][] {
  return areas()
    .others()
    .map((other) => [other.area.id, other.tabs.map((item) => item.id)]);
}

describe('the tabs of a product', () => {
  beforeEach(() => {
    localStorage.clear();
    lang.set('en');
    catalogue.set(MESSAGES);
    payload.set(bootAs(ADMIN, WIDGETS, TWO));
    TestBed.configureTestingModule({
      providers: [
        provideRouter(ROUTES),
        provideLocationMocks(),
        { provide: KeelBoot, useValue: bootStub },
        { provide: KeelI18n, useValue: i18nStub },
        { provide: KeelDescriptors, useValue: descriptorsStub },
        { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
      ],
    });
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it('every entry has a tab of its own name and icon, and the number stays with its function', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.list');
    await go('/f/dns.zone.list');
    expect(ids()).toEqual([ZONES_TAB, RECORDS_TAB]);
    expect(
      tabs()
        .tabs()
        .map((item) => [item.label, item.icon]),
    ).toEqual([
      ['Zones', 'network'],
      ['Records', 'database'],
    ]);

    await keel.openInNewTab(entryOf(TWO, 'dns.zone.list'));
    await settle();
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
    expect(keel.address('/f/dns.zone.list')).toBe('/f/dns.zone.list?_tab=2');
    expect(keel.address('/f/dns.record.list')).toBe('/f/dns.record.list');
  });

  it('shows the product of the open screen and lists the others, a foreign child staying where it began', async () => {
    const keel = workspace();
    await go('/');
    await go('/f/dns.zone.list');
    await go('/f/kube.pod.list');
    await open('dns.zone.get', { id: 'z1' });
    const child = '/f/dns.zone.get?id=z1';
    expect(areas().shown()).toBe(KUBE_AREA);
    expect(stripIds()).toEqual(['home', PODS_TAB, child]);
    expect(otherIds()).toEqual([[DNS_AREA, [ZONES_TAB]]]);

    await go('/');
    expect(areas().shown()).toBe(KUBE_AREA);
    expect(stripIds()).toEqual(['home']);
    expect(otherIds()).toEqual([]);

    const before = ids();
    keel.closeOthers(tab('home'));
    await settle();
    expect(ids()).toEqual(before);

    await go('/f/kube.pod.list');
    expect(stripIds()).toEqual(['home', PODS_TAB, child]);
  });

  it('after a reload on the home screen shows home alone and keeps the menu of the product used last', async () => {
    const stored = (id: string, func: string, lastActive: number): PhxTab => ({
      id,
      label: func,
      data: { url: `/f/${func}`, func, lastActive },
    });
    store(ADMIN, [stored(ZONES_TAB, 'dns.zone.list', 5), stored(PODS_TAB, 'kube.pod.list', 3)]);
    await go('/');
    workspace();
    await settle();
    expect(areas().shown()).toBe(DNS_AREA);
    expect(stripIds()).toEqual(['home']);
  });

  it('with one area the home screen keeps the whole strip', async () => {
    payload.set(bootAs(ADMIN, WIDGETS, [TWO[0]]));
    workspace();
    await go('/');
    await go('/f/dns.zone.list');
    await go('/');
    expect(stripIds()).toEqual(['home', ZONES_TAB]);
  });

  it('closing acts inside the product and never comes to another one', async () => {
    const keel = workspace();
    await go('/');
    await go('/f/dns.zone.list');
    await go('/f/kube.pod.list');
    await go('/f/kube.node.list');
    await go('/f/dns.record.list');
    await go('/f/kube.pod.list');

    keel.close(tab(ZONES_TAB));
    await settle();
    expect(url()).toBe('/f/kube.pod.list');

    keel.closeOthers(tab(PODS_TAB));
    await settle();
    expect(ids()).toEqual(['home', PODS_TAB, RECORDS_TAB]);

    keel.close(tab(PODS_TAB));
    await settle();
    expect(url()).toBe('/');
    expect(areas().shown()).toBe(KUBE_AREA);

    await go('/f/kube.node.list');
    keel.closeAll();
    await settle();
    expect(ids()).toEqual(['home', RECORDS_TAB]);
    expect(url()).toBe('/');
  });

  it('the limit counts the tabs of the product being opened into alone', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
    workspace();
    await go('/f/kube.pod.get?id=1');
    for (let row = 1; row <= 21; row++) {
      await go(`/f/dns.zone.get?id=${row}`);
    }
    expect(stripIds()).toHaveLength(20);
    expect(ids()).toContain('/f/kube.pod.get?id=1');
    expect(ids()).not.toContain('/f/dns.zone.get?id=1');
  });

  it('a menu item of another product takes over the tab that product used last', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/kube.pod.list');

    await choose('dns.record.list');
    expect(ids()).toEqual([RECORDS_TAB, PODS_TAB]);
    expect(tabs().activeId()).toBe(RECORDS_TAB);
  });

  it('a menu item open in a tab is gone to from another product and takes over nothing', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.record.list');
    await go('/f/kube.pod.list');

    await choose('dns.zone.list');
    expect(tabs().activeId()).toBe(ZONES_TAB);
    expect(ids()).toEqual([ZONES_TAB, RECORDS_TAB, PODS_TAB]);
  });

  it('Back over another product takes over the tab of the product of the address', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    workspace();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go('/f/dns.zone.list');
    await choose('dns.record.list');
    await go('/f/kube.pod.list');

    await travel(-2);
    expect(url()).toBe('/f/dns.zone.list');
    expect(ids()).toEqual([ZONES_TAB, PODS_TAB]);
    expect(tabs().activeId()).toBe(ZONES_TAB);
  });

  it('after a delete on the page of an object returns to the open tab of the list', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    const keel = workspace();
    await go('/f/dns.zone.list');
    await keel.openInNewTab(entryOf(TWO, 'dns.zone.list'));
    await settle();
    await open('dns.zone.get', { id: 'z1' });
    expect(ids()).toEqual([ZONES_TAB, `${ZONES_TAB}?_tab=2`, '/f/dns.zone.get?id=z1']);

    await keel.replace('/f/dns.zone.list');
    await settle();
    expect(ids()).toEqual([ZONES_TAB, `${ZONES_TAB}?_tab=2`]);
    expect(tabs().activeId()).toBe(`${ZONES_TAB}?_tab=2`);
    expect(url()).toBe('/f/dns.zone.list?_tab=2');
  });

  it('a stored tab of a whole section takes the tab of its screen, the fresher of two staying', async () => {
    payload.set(bootAs(ADMIN, [], TWO));
    const section = '/dns/zones';
    const child = '/f/dns.zone.get?id=z1';
    const data = (screen: string, lastActive: number) => ({
      url: screen,
      func: screen.slice('/f/'.length).split('?')[0],
      lastActive,
    });
    localStorage.setItem(
      KEY(ADMIN),
      JSON.stringify({
        v: 2,
        tabs: [
          { id: RECORDS_TAB, label: 'old', data: data('/f/dns.record.list', 1) },
          {
            id: section,
            label: 'Zone section',
            group: section,
            data: data('/f/dns.record.list', 3),
          },
          { id: child, label: 'z1', group: section, data: { ...data(child, 4), opener: section } },
          {
            id: `${section}?_tab=2`,
            label: 'Zone section',
            data: data('/f/dns.zone.list?_tab=2', 2),
          },
        ],
        active: null,
        lists: { [`${section}|dns.record.list`]: LIST },
      }),
    );
    const keel = workspace();
    await settle();
    expect(ids()).toEqual([RECORDS_TAB, child, `${ZONES_TAB}?_tab=2`]);
    expect(tab(RECORDS_TAB).label).toBe('Records');
    expect(groups().slice(0, 2)).toEqual([
      [RECORDS_TAB, RECORDS_TAB],
      [child, RECORDS_TAB],
    ]);
    expect(tab(child).data).toMatchObject({ opener: RECORDS_TAB });
    expect(keel.listState(RECORDS_TAB, 'dns.record.list')).toEqual(LIST);
  });
});
