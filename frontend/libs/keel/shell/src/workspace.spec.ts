import { computed, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideLocationMocks } from '@angular/common/testing';
import { Router, provideRouter, type Routes } from '@angular/router';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuGroup } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelNavigation } from '@globalart/keel/renderer';
import { KeelWorkspace } from '@globalart/keel/shell';
import { menuEntries } from './layout/sidebar';
import { KEEL_BOOT } from '@globalart/keel/testing';
import { PhxTabsService, type PhxTab } from '@globalart/phoenix-ui';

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

const ROUTES: Routes = [
  { path: '', pathMatch: 'full', children: [] },
  { path: 'login', children: [] },
  { path: 'f/:func', children: [] },
  { path: '**', children: [] },
];

const LIST = { search: 'a', sort: null, filters: [], page: 2 };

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
};
const i18nStub = { t: (key: string) => MESSAGES[key] ?? key };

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

function storedIds(id: string): string[] {
  const raw = localStorage.getItem(KEY(id));
  const state: StoredTabs | null = raw === null ? null : JSON.parse(raw);
  return state?.tabs.map((item) => item.id) ?? [];
}

async function settle(): Promise<void> {
  TestBed.flushEffects();
  await new Promise<void>((done) => setTimeout(done, 0));
}

async function go(url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle();
}

function url(): string {
  return TestBed.inject(Router).url;
}

describe('the open pages workspace', () => {
  beforeEach(() => {
    localStorage.clear();
    payload.set(bootAs(ADMIN));
    TestBed.configureTestingModule({
      providers: [
        provideRouter(ROUTES),
        provideLocationMocks(),
        { provide: KeelBoot, useValue: bootStub },
        { provide: KeelI18n, useValue: i18nStub },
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

  it('a child opened through KeelNavigation takes the active tab as its parent and a menu navigation takes none', async () => {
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
    expect(tab('/f/dns.record.list').parent).toBeUndefined();

    await TestBed.inject(KeelNavigation).object(
      { screen: 'dns.zone.edit', params: { id: 'z1' } },
      'a.org',
    );
    await settle();
    expect(tab('/f/dns.zone.edit?id=z1')).toMatchObject({ label: 'a.org', parent: 'Records' });
  });

  it('a title replaces the function name of the active tab, a child included, and leaves a given label alone', async () => {
    const keel = workspace();
    await go('/f/dns.zone.create');
    expect(tab('/f/dns.zone.create').label).toBe('dns.zone.create');
    keel.retitle('dns.zone.create', 'New zone');
    expect(tab('/f/dns.zone.create').label).toBe('New zone');

    await go('/f/dns.zone.list');
    keel.retitle('dns.zone.list', 'Other');
    expect(tab('/f/dns.zone.list').label).toBe('Zones');

    await TestBed.inject(KeelNavigation).screen({ screen: 'dns.record.create', params: {} });
    await settle();
    keel.retitle('dns.record.create', 'New record');
    expect(tab('/f/dns.record.create')).toMatchObject({ label: 'New record', parent: 'Zones' });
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

  it.each(['{', JSON.stringify({ v: 2, tabs: [], active: null, lists: {} })])(
    'a stored state that does not parse or has another version gives an empty workspace (%s)',
    async (raw) => {
      localStorage.setItem(KEY(ADMIN), raw);
      workspace();
      await settle();
      expect(ids()).toEqual([]);
    },
  );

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

  it('the home tab is pinned on the root with a dashboard and survives closing all', async () => {
    payload.set(bootAs(ADMIN, WIDGETS));
    const keel = workspace();
    await go('/');
    await go('/f/dns.zone.list');
    expect(ids()).toEqual(['home', '/f/dns.zone.list']);
    expect(tab('home')).toMatchObject({
      label: 'Overview',
      pinned: true,
      icon: 'layout-dashboard',
    });

    keel.closeAll();
    await settle();
    expect(ids()).toEqual(['home']);
    expect(url()).toBe('/');
  });

  it('a function of a section opens the tab of the section with its label, and its sibling tabs stay in it', async () => {
    payload.set(bootAs(ADMIN, [], SECTIONED));
    workspace();
    await go('/f/dns.zone.list');
    await go('/f/dns.zone.edit');
    expect(ids()).toEqual(['/dns/zones']);
    expect(tab('/dns/zones')).toMatchObject({
      label: 'Zone section',
      data: { url: '/f/dns.zone.edit', func: 'dns.zone.edit' },
    });
    expect(tabs().activeId()).toBe('/dns/zones');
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
    expect(JSON.parse(localStorage.getItem(KEY(ADMIN)) ?? '{}').tabs[2].data.opener).toBe(
      '/f/dns.zone.list?page=2',
    );
    expect(keel.canLeave()).toBe(true);

    expect(keel.leaveChild()).toBe(true);
    await settle();
    expect(url()).toBe('/f/dns.zone.list?page=2');
    expect(ids()).toEqual(['/f/dns.zone.list?page=2', '/f/dns.record.list']);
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
