import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Location } from '@angular/common';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { NavigationStart, Router } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type {
  Boot,
  BootMenuItem,
  BootShortcut,
  BootSwitcher,
  Choice,
  Envelope,
  OptionsQuery,
} from '@globalart/keel/meta';
import { KeelLayoutComponent, KeelWorkspace, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { PhxTabsService } from '@globalart/phoenix-ui';
import { NEVER, Subject, filter, of, type Observable } from 'rxjs';
import { KeelProductMenu } from './product-menu.service';

const BOOT = resolve(__dirname, '../../../../../../contracts/fixtures/boot.json');
const OPTIONS = 'kube.cluster.options';
const NAMESPACES = 'kube.namespace.options';

const MESSAGES = {
  keel: {
    shell: {
      menu: {
        none: 'Nothing to choose',
        narrow_default: 'All but system',
        narrow_gone: 'not found',
        narrow_only: 'Shown only: {names}',
        narrow_only_more: 'Shown only: {names} and {count} more',
        narrow_show_all: 'Show all',
      },
    },
  },
  kube: {
    menu: {
      title: 'Kubernetes',
      cluster: 'Cluster',
      namespaces: 'Namespaces',
      workloads: 'Workloads',
      flux: 'Flux',
      custom: 'Custom',
    },
    definition: { list: { title: 'Definitions' } },
    node: { list: { title: 'Nodes' } },
    pod: { list: { title: 'Pods' } },
    flux: { list: { title: 'Sources' } },
    cluster: { all: 'All clusters', edit: 'Edit {name}', create: 'Connect a cluster' },
  },
};

const SWITCHER: BootSwitcher = {
  label: 'kube.menu.cluster',
  func: OPTIONS,
  param: 'cluster',
  all: { func: 'kube.cluster.list', label: 'kube.cluster.all' },
  edit: { func: 'kube.cluster.edit', label: 'kube.cluster.edit' },
  create: { func: 'kube.cluster.create', label: 'kube.cluster.create' },
};

const NARROWED: BootSwitcher = {
  ...SWITCHER,
  narrow: { label: 'kube.menu.namespaces', func: NAMESPACES, param: 'namespaces' },
};

const REACHING: BootSwitcher = {
  ...SWITCHER,
  narrow: {
    label: 'kube.menu.namespaces',
    func: NAMESPACES,
    param: 'namespaces',
    also: ['kube.custom.list'],
  },
};

const PODS = '/f/kube.pod.list?cluster=c1';
const NODES = '/f/kube.node.list?cluster=c1';
const CUSTOM = '/f/kube.custom.list?cluster=c1&kind=widgets';

const NAMES: Choice[] = [
  { value: 'data', label: 'data', hint: '22 pods' },
  { value: 'shop', label: 'shop', hint: '38 pods' },
];

const CLUSTERS: Choice[] = [
  { value: 'c1', label: 'production', tone: 'success' },
  { value: 'c2', label: 'staging', tone: 'warning', absent: ['kube/resources/flux'] },
];

const WORKLOADS = 'kube/resources/workloads';
const FLUX = 'kube/resources/flux';
const KUBE = 'kube/resources';

const TILES: BootShortcut[] = [
  { screen: 'hosting.site.list', label: 'hosting.site.list.title', icon: 'globe' },
];

function node(path: string, func: string, extra: Partial<BootMenuItem> = {}): BootMenuItem {
  return { path, func, label: `${func}.title`, ...extra };
}

function section(switcher: BootSwitcher, more: readonly BootMenuItem[]): BootMenuItem {
  return node('kube/resources', 'kube.node.list', {
    label: 'kube.menu.title',
    icon: 'ship-wheel',
    own_menu: true,
    switcher,
    children: [
      node('kube/resources/nodes', 'kube.node.list', { scoped: true }),
      node('kube/resources/workloads', 'kube.pod.list', {
        label: 'kube.menu.workloads',
        children: [
          node('kube/resources/workloads/pods', 'kube.pod.list', { scoped: true, narrowed: true }),
        ],
      }),
      node('kube/resources/flux', 'kube.flux.list', {
        label: 'kube.menu.flux',
        children: [node('kube/resources/flux/sources', 'kube.flux.list', { scoped: true })],
      }),
      ...more,
    ],
  });
}

function clusterBoot(switcher: BootSwitcher, more: readonly BootMenuItem[] = []): Boot {
  const boot = JSON.parse(readFileSync(BOOT, 'utf8')) as Boot;
  const [first] = boot.products;
  boot.products.push({ ...first, id: 'kube' });
  boot.menu.push({
    id: 'kube',
    product: 'kube',
    label: 'kube.menu.title',
    icon: 'ship-wheel',
    items: [section(switcher, more)],
  });
  return boot;
}

function storageKey(boot: Boot): string {
  return `keel.menu.v1.${boot.principal?.id}`;
}

function remember(boot: Boot, value: string): void {
  const sections = { 'kube/resources': { value } };
  localStorage.setItem(storageKey(boot), JSON.stringify({ v: 1, sections }));
}

function holdOptions(client: KeelMockClient, answer: Observable<Envelope<unknown>>): void {
  const call = client.call.bind(client);
  jest
    .spyOn(client, 'call')
    .mockImplementation((func, params, options) =>
      func === OPTIONS ? answer : call(func, params, options),
    );
}

function remembered(boot: Boot): string | null {
  const raw = localStorage.getItem(storageKey(boot));
  return raw === null ? null : JSON.parse(raw).sections['kube/resources'].value;
}

type Fixture = ComponentFixture<KeelLayoutComponent>;

interface Rendered {
  fixture: Fixture;
  client: KeelMockClient;
  boot: Boot;
}

async function settle(fixture: Fixture): Promise<void> {
  for (let round = 0; round < 3; round++) {
    fixture.detectChanges();
    await new Promise<void>((done) => setTimeout(done, 0));
  }
  fixture.detectChanges();
}

async function render(
  choices: Choice[] = CLUSTERS,
  switcher: BootSwitcher = SWITCHER,
  shortcuts: BootShortcut[] = [],
  more: readonly BootMenuItem[] = [],
): Promise<Rendered> {
  const boot: Boot = { ...clusterBoot(switcher, more), shortcuts };
  const client = new KeelMockClient({
    boot,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      [OPTIONS]: okEnvelope({ data: choices, more: false }),
      [NAMESPACES]: okEnvelope({ data: NAMES, more: false, total: NAMES.length }),
    },
  });
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelLayoutComponent);
  await settle(fixture);
  return { fixture, client, boot };
}

async function go(fixture: Fixture, url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle(fixture);
}

async function followTo(fixture: Fixture, url: string): Promise<void> {
  const workspace = TestBed.inject(KeelWorkspace);
  workspace.expectChild(workspace.activeId());
  await go(fixture, url);
}

async function back(fixture: Fixture): Promise<void> {
  TestBed.inject(Location).back();
  await settle(fixture);
}

function find(fixture: Fixture, selector: string): HTMLElement | null {
  const sidebar = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
  return sidebar?.querySelector<HTMLElement>(selector) ?? null;
}

function areaLink(fixture: Fixture, id: string): HTMLElement | null {
  const element = fixture.nativeElement as HTMLElement;
  return element.querySelector<HTMLElement>(`keel-areas a[data-area="${id}"]`);
}

function menuShown(fixture: Fixture): string | null | undefined {
  const element = fixture.nativeElement as HTMLElement;
  return element.querySelector('phx-sidebar')?.getAttribute('data-menu');
}

function homeSign(fixture: Fixture): HTMLElement | null {
  const element = fixture.nativeElement as HTMLElement;
  return element.querySelector<HTMLElement>('keel-areas a[data-home]');
}

function searchField(fixture: Fixture): HTMLInputElement {
  const field = find(fixture, 'keel-menu-head phx-sidebar-search input');
  if (!(field instanceof HTMLInputElement)) {
    throw new Error('no search field in the menu');
  }
  return field;
}

async function type(fixture: Fixture, value: string): Promise<void> {
  const field = searchField(fixture);
  field.value = value;
  field.dispatchEvent(new Event('input'));
  await settle(fixture);
}

function hit(fixture: Fixture, func: string): HTMLElement | null {
  return find(fixture, `keel-menu-hits a[data-hit="${func}"]`);
}

async function browse(fixture: Fixture, area: string): Promise<void> {
  fixture.componentRef.injector.get(KeelProductMenu).showArea(area);
  await settle(fixture);
}

async function click(fixture: Fixture, target: HTMLElement | null): Promise<void> {
  target?.click();
  await settle(fixture);
}

function link(fixture: Fixture, func: string): HTMLElement | null {
  return find(fixture, `phx-sidebar-item[data-func="${func}"] a`);
}

function chosen(fixture: Fixture): string | undefined {
  return find(fixture, 'keel-product-head .pick .text')?.textContent?.trim();
}

function branch(fixture: Fixture): HTMLElement | null {
  return find(fixture, 'phx-sidebar-item.branch > .row > button.item');
}

function branchNamed(fixture: Fixture, path: string): HTMLElement | null {
  return find(fixture, `phx-sidebar-item[data-branch="${path}"] > .row > button.item`);
}

function openBranches(fixture: Fixture): string[] {
  const sidebar = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
  return [...(sidebar?.querySelectorAll<HTMLElement>('phx-sidebar-item.branch') ?? [])]
    .filter((item) => item.querySelector('button.item')?.getAttribute('aria-expanded') === 'true')
    .map((item) => item.dataset['branch'] ?? '');
}

function tabIds(): string[] {
  return TestBed.inject(PhxTabsService)
    .tabs()
    .map((tab) => tab.id);
}

function popupItem(selector: string): HTMLElement | null {
  return document.body.querySelector<HTMLElement>(`phx-dropdown-item${selector}`);
}

function narrowButton(fixture: Fixture): HTMLElement | null {
  return find(fixture, 'keel-product-narrow .narrow');
}

function popup<T extends HTMLElement>(selector: string): T | null {
  return document.body.querySelector<T>(`.cdk-overlay-container ${selector}`);
}

function remembersNarrow(boot: Boot): unknown {
  const raw = localStorage.getItem(storageKey(boot));
  return raw === null ? undefined : JSON.parse(raw).sections['kube/resources']?.narrowed;
}

function shownLine(fixture: Fixture): string | undefined {
  const element = fixture.nativeElement as HTMLElement;
  return element.querySelector('keel-product-shown [role="status"]')?.textContent?.trim();
}

function showAll(fixture: Fixture): HTMLElement | null {
  const element = fixture.nativeElement as HTMLElement;
  return element.querySelector<HTMLElement>('keel-product-shown [data-action="show-all"]');
}

function url(): string {
  return TestBed.inject(Router).url;
}

describe('the menu of a product', () => {
  beforeEach(() => localStorage.clear());

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it('takes the first choice, and another one reopens the highlighted entry with it in place', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    expect(chosen(fixture)).toBe('production');
    expect(link(fixture, 'kube.pod.list')?.getAttribute('href')).toBe(
      '/f/kube.pod.list?cluster=c1',
    );
    expect(link(fixture, 'kube.pod.list')?.getAttribute('aria-current')).toBe('page');
    expect(branch(fixture)?.getAttribute('aria-expanded')).toBe('true');

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl').mockResolvedValue(true);
    await click(fixture, popupItem('[data-choice="c2"]'));
    expect(navigate).toHaveBeenCalledWith('/f/kube.pod.list?cluster=c2', { replaceUrl: true });
  });

  it('follows the value of the address, hides what it has not and remembers it', async () => {
    const { fixture, boot } = await render();
    await go(fixture, '/f/kube.node.list?cluster=c2');
    expect(chosen(fixture)).toBe('staging');
    expect(link(fixture, 'kube.flux.list')).toBeNull();
    expect(remembered(boot)).toBe('c2');

    await go(fixture, '/f/kube.node.list?page=2');
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?page=2&cluster=c2');
  });

  it('drops a remembered value that is no longer a choice', async () => {
    const boot = clusterBoot(SWITCHER);
    remember(boot, 'gone');
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    expect(chosen(fixture)).toBe('production');
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c1');
    expect(remembered(boot)).toBe('c1');
  });

  it('opens the list of all of a clicked area without a choice, its scoped entries disabled', async () => {
    const { fixture } = await render([]);
    await go(fixture, '/f/hosting.site.list');
    await click(fixture, areaLink(fixture, KUBE));
    expect(url()).toBe('/f/kube.cluster.list');
    expect(chosen(fixture)).toBe('Cluster');
    expect(link(fixture, 'kube.node.list')?.getAttribute('aria-disabled')).toBe('true');
  });

  it('opens the last tab of a clicked area with its strip, and nothing from inside it', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list?cluster=c1');
    await go(fixture, '/f/hosting.site.list');
    const tabs = tabIds();

    await click(fixture, areaLink(fixture, KUBE));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
    expect(tabIds()).toEqual(tabs);
    expect(menuShown(fixture)).toBe(KUBE);
    expect(areaLink(fixture, KUBE)?.getAttribute('aria-current')).toBe('true');
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('phx-tab-bar')?.querySelectorAll('[role="tab"]')).toHaveLength(1);

    const started = jest.fn();
    TestBed.inject(Router)
      .events.pipe(filter((event) => event instanceof NavigationStart))
      .subscribe(started);
    await click(fixture, areaLink(fixture, KUBE));
    expect(started).not.toHaveBeenCalled();
  });

  it('on a phone shows the menu of a clicked area and leaves the screen and the tabs alone', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/hosting.site.list');
    const tabs = tabIds();

    fixture.componentRef.injector.get(KeelProductMenu).openArea(KUBE, true);
    await settle(fixture);
    expect(menuShown(fixture)).toBe(KUBE);
    expect(url()).toBe('/f/hosting.site.list');
    expect(tabIds()).toEqual(tabs);
  });

  it('keeps the menu of another area when the boot is read again', async () => {
    const { fixture, client, boot } = await render();
    await go(fixture, '/f/hosting.site.list');
    await browse(fixture, KUBE);
    const next: Boot = { ...boot, meta: 'next' };
    jest.spyOn(client, 'boot').mockReturnValue(of({ body: next, etag: '"next"' }));
    await TestBed.inject(KeelBoot).refresh();
    await settle(fixture);
    expect(menuShown(fixture)).toBe(KUBE);
  });

  it('opens the only entry of an area at once', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, areaLink(fixture, 'hosting'));
    expect(url()).toBe('/f/hosting.site.list');
    expect(menuShown(fixture)).toBe('hosting');
  });

  it('puts the menu of the screen back on a click on the active tab, a link and the history', async () => {
    const { fixture } = await render();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go(fixture, '/f/kube.pod.list?cluster=c1');
    await go(fixture, '/f/hosting.site.list');

    await browse(fixture, KUBE);
    const root = fixture.nativeElement as HTMLElement;
    const tab = root.querySelector<HTMLElement>('phx-tab-bar [role="tab"][aria-selected="true"]');
    expect(tab).not.toBeNull();
    await click(fixture, tab);
    expect(menuShown(fixture)).toBe('hosting');

    await browse(fixture, KUBE);
    await go(fixture, '/f/hosting.site.list?page=2');
    expect(menuShown(fixture)).toBe('hosting');

    await browse(fixture, KUBE);
    await back(fixture);
    expect(url()).toBe('/f/hosting.site.list');
    expect(menuShown(fixture)).toBe('hosting');
  });

  it('builds the entries of another area from the remembered choice, not from the screen', async () => {
    const { fixture, boot } = await render();
    await go(fixture, '/f/kube.node.list?cluster=c2');
    await go(fixture, '/f/hosting.site.list?cluster=c1');
    await browse(fixture, KUBE);
    expect(chosen(fixture)).toBe('staging');
    expect(remembered(boot)).toBe('c2');
    expect(link(fixture, 'kube.pod.list')?.getAttribute('href')).toBe(
      '/f/kube.pod.list?cluster=c2',
    );

    await click(fixture, link(fixture, 'kube.pod.list'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c2');
    expect(areaLink(fixture, KUBE)?.getAttribute('aria-current')).toBe('true');
  });

  it('opens the first screen of an area clicked on the home page and slides the menu out', async () => {
    const { fixture } = await render(CLUSTERS, SWITCHER, TILES);
    await go(fixture, '/');
    const menu = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
    expect(menu?.classList).toContain('compact');

    await click(fixture, areaLink(fixture, KUBE));
    expect(menu?.classList).not.toContain('compact');
    expect(menuShown(fixture)).toBe(KUBE);
    expect(url()).toBe('/f/kube.node.list?cluster=c1');
  });

  it('slides the menu folded by the pin out on a click', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/hosting.site.list');
    await click(fixture, find(fixture, 'button.pin'));
    const menu = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
    expect(menu?.classList).toContain('compact');

    await click(fixture, areaLink(fixture, KUBE));
    expect(menu?.classList).not.toContain('compact');
    expect(menuShown(fixture)).toBe(KUBE);
    expect(url()).toBe('/f/kube.node.list?cluster=c1');
  });

  it('leaves a click with Ctrl on an area to the browser', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/hosting.site.list');
    let taken: boolean | null = null;
    const record = (event: Event): void => {
      taken = event.defaultPrevented;
      event.preventDefault();
    };
    document.addEventListener('click', record, { once: true });
    const event = new MouseEvent('click', { bubbles: true, cancelable: true, ctrlKey: true });
    areaLink(fixture, KUBE)?.dispatchEvent(event);
    await settle(fixture);
    expect(taken).toBe(false);
    expect(url()).toBe('/f/hosting.site.list');
  });

  it('shows the last area on the home page and adds a history entry for a choice made there', async () => {
    const { fixture } = await render(CLUSTERS, SWITCHER, TILES);
    await go(fixture, '/f/kube.node.list');
    expect(areaLink(fixture, KUBE)?.classList).toContain('current');
    expect(areaLink(fixture, KUBE)?.classList).toContain('shown');
    await go(fixture, '/');
    expect(url()).toBe('/');
    expect(menuShown(fixture)).toBe(KUBE);
    expect(areaLink(fixture, KUBE)?.classList).not.toContain('current');
    expect(areaLink(fixture, KUBE)?.classList).not.toContain('shown');
    expect(areaLink(fixture, KUBE)?.getAttribute('aria-current')).toBeNull();
    expect(homeSign(fixture)?.getAttribute('aria-current')).toBe('page');

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl').mockResolvedValue(true);
    await click(fixture, popupItem('[data-choice="c2"]'));
    expect(navigate).toHaveBeenCalledWith('/f/kube.node.list?cluster=c2');
  });

  it('opens a found entry with the remembered choice', async () => {
    const boot = clusterBoot(SWITCHER);
    remember(boot, 'c2');
    const { fixture } = await render();
    await go(fixture, '/f/hosting.site.list');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c2');
    expect(find(fixture, 'keel-menu-hits')).toBeNull();
  });

  it('opens a found entry in the current tab of its product', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list?cluster=c1');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    expect(tabIds()).toEqual(['/kube/resources/kube.pod.list']);
  });

  it('leads a found entry to the list of all without any choice', async () => {
    const { fixture } = await render([]);
    await go(fixture, '/f/hosting.site.list');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    expect(url()).toBe('/f/kube.cluster.list');
  });

  it('opens "All clusters" in a tab of its own and the first scoped entry from it in its own', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-link="all"]'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.cluster.list');
    expect(tabIds()).toEqual([
      '/kube/resources/kube.pod.list',
      '/kube/resources/kube.cluster.list',
    ]);
    expect(find(fixture, 'keel-product-head')).not.toBeNull();
    expect(find(fixture, 'phx-sidebar-item [aria-current="page"]')).toBeNull();

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-choice="c2"]'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c2');
    expect(tabIds()).toHaveLength(3);
    expect(tabIds()).toContain('/kube/resources/kube.node.list');
  });

  it('opens "Edit" as a child of the product tab, which leads back when left', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-link="edit"]'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.cluster.edit?id=c1');

    expect(TestBed.inject(KeelWorkspace).leaveChild()).toBe(true);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c1');
    expect(tabIds()).toEqual(['/kube/resources/kube.node.list']);
  });

  it('draws only the links the boot names', async () => {
    const { fixture } = await render(CLUSTERS, {
      label: 'kube.menu.cluster',
      func: OPTIONS,
      param: 'cluster',
      all: { func: 'kube.cluster.list', label: 'kube.cluster.all' },
    });
    await go(fixture, '/f/kube.node.list');
    await click(fixture, find(fixture, 'keel-product-head .pick'));
    expect(popupItem('[data-link="all"]')?.textContent?.trim()).toBe('All clusters');
    expect(popupItem('[data-link="edit"]')).toBeNull();
    expect(popupItem('[data-link="create"]')).toBeNull();
  });

  it('keeps every branch closed outside them, and one open at most', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    expect(openBranches(fixture)).toEqual([]);

    await click(fixture, branchNamed(fixture, WORKLOADS));
    expect(openBranches(fixture)).toEqual([WORKLOADS]);
    await click(fixture, branchNamed(fixture, FLUX));
    expect(openBranches(fixture)).toEqual([FLUX]);
  });

  it('opens the branch of the screen arrived at, and none outside them', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    expect(openBranches(fixture)).toEqual([WORKLOADS]);
    await go(fixture, '/f/kube.flux.list');
    expect(openBranches(fixture)).toEqual([FLUX]);
    await go(fixture, '/f/kube.node.list');
    expect(openBranches(fixture)).toEqual([]);
  });

  it('lets the branch of the screen be closed, and keeps its header marked', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    expect(branchNamed(fixture, WORKLOADS)?.getAttribute('aria-current')).toBeNull();
    await click(fixture, branchNamed(fixture, WORKLOADS));
    expect(openBranches(fixture)).toEqual([]);
    expect(branchNamed(fixture, WORKLOADS)?.getAttribute('aria-current')).toBe('page');
  });

  it('forgets what was open when the layout starts again', async () => {
    const before = await render();
    await go(before.fixture, '/f/kube.node.list');
    await click(before.fixture, branchNamed(before.fixture, WORKLOADS));
    TestBed.resetTestingModule();

    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    expect(openBranches(fixture)).toEqual([]);
  });

  it('keeps the header that was clicked in place when a branch above it closes', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    const header = branchNamed(fixture, FLUX);
    const menu = header?.closest('.menu');
    if (!header || !menu) {
      throw new Error('no branch in a menu');
    }
    Object.defineProperty(menu, 'scrollTop', { value: 100, writable: true });
    const above = (): boolean => openBranches(fixture).includes(WORKLOADS);
    jest
      .spyOn(header, 'getBoundingClientRect')
      .mockImplementation(() => ({ top: above() ? 200 : 120 }) as DOMRect);

    await click(fixture, header);
    expect(openBranches(fixture)).toEqual([FLUX]);
    expect(menu.scrollTop).toBe(20);
  });

  it('lets a second tab of the product keep its own value on a screen without it', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list?cluster=c1');
    await go(fixture, '/f/kube.node.list?cluster=c2&_tab=2');
    await go(fixture, '/f/kube.cluster.list?_tab=2');
    await go(fixture, '/f/kube.node.list?cluster=c1');
    await go(fixture, '/f/kube.cluster.list?_tab=2');
    expect(tabIds()).toEqual([
      '/kube/resources/kube.node.list',
      '/kube/resources/kube.node.list?_tab=2',
      '/kube/resources/kube.cluster.list?_tab=2',
    ]);
    expect(chosen(fixture)).toBe('staging');
  });

  it('opens the list of all when the choices cannot be read and nothing is remembered', async () => {
    const { fixture, client } = await render();
    client.answer(
      OPTIONS,
      errorEnvelope({ code: 'not_found', key: 'keel.error.function_not_found' }),
    );
    await go(fixture, '/f/hosting.site.list');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.cluster.list');
  });

  it('opens a product at once with the remembered value while the choices are on their way', async () => {
    const boot = clusterBoot(SWITCHER);
    remember(boot, 'c2');
    const { fixture, client } = await render();
    holdOptions(client, NEVER);
    await go(fixture, '/f/hosting.site.list');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.pod.list?cluster=c2');
  });

  it('stays where the person went while the choices were being read', async () => {
    const { fixture, client } = await render();
    const slow = new Subject<Envelope<unknown>>();
    holdOptions(client, slow);
    await go(fixture, '/f/hosting.site.list');
    await type(fixture, 'pods');
    await click(fixture, hit(fixture, 'kube.pod.list'));
    await go(fixture, '/f/dns.zone.list');
    slow.next(okEnvelope({ data: CLUSTERS, more: false }));
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.list');
  });

  it('reads the memory of the person who is now signed in', async () => {
    const { fixture, client, boot } = await render();
    await go(fixture, '/f/kube.node.list?cluster=c2');
    await go(fixture, '/f/hosting.site.list');
    const principal = boot.principal && { ...boot.principal, id: 'other' };
    const other: Boot = { ...boot, principal };
    remember(other, 'c1');
    jest.spyOn(client, 'boot').mockReturnValue(of({ body: other, etag: '"other"' }));
    await TestBed.inject(KeelBoot).refresh();
    await settle(fixture);
    await click(fixture, areaLink(fixture, KUBE));
    await click(fixture, link(fixture, 'kube.node.list'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c1');
    expect(remembered(boot)).toBe('c2');
  });

  it('forgets the search of the menu when another area is shown', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    await type(fixture, 'pods');
    expect(find(fixture, 'keel-menu-hits')).not.toBeNull();
    await go(fixture, '/f/hosting.site.list');
    expect(find(fixture, 'keel-menu-hits')).toBeNull();
    expect(searchField(fixture).value).toBe('');
  });

  it('has no second choice without a value of the first', async () => {
    const { fixture } = await render([], NARROWED);
    await go(fixture, '/f/hosting.site.list');
    await click(fixture, areaLink(fixture, KUBE));
    expect(find(fixture, 'keel-product-head')).not.toBeNull();
    expect(narrowButton(fixture)).toBeNull();
  });

  it('takes the names of the address alone, without remembering, for narrowed entries only', async () => {
    const { fixture, boot } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list?cluster=c1&namespaces=data,BAD_1,data,shop');
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=data,shop');
    expect(narrowButton(fixture)?.textContent?.trim()).toBe('data +1');
    expect(link(fixture, 'kube.pod.list')?.getAttribute('href')).toBe(
      '/f/kube.pod.list?cluster=c1&namespaces=data,shop',
    );
    expect(link(fixture, 'kube.node.list')?.getAttribute('href')).toBe(
      '/f/kube.node.list?cluster=c1',
    );
    expect(remembersNarrow(boot)).toBeUndefined();
  });

  it('keeps the line of the screen under the menu of another area, and shows all from it', async () => {
    const { fixture } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list?cluster=c1&namespaces=data');
    const line = shownLine(fixture);
    expect(line).toContain('data');

    await browse(fixture, 'account');
    expect(menuShown(fixture)).toBe('account');
    expect(shownLine(fixture)).toBe(line);
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=data');

    await click(fixture, showAll(fixture));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
    expect(menuShown(fixture)).toBe(KUBE);
    expect(shownLine(fixture)).toBe('');
  });

  it('applies on Show alone and keeps a choice for each value above it', async () => {
    const { fixture, boot, client } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list');
    await click(fixture, narrowButton(fixture));
    expect(client.callsOf(NAMESPACES).at(-1)?.params).toMatchObject({ scope: { cluster: 'c1' } });
    await click(fixture, popup('[data-value="shop"]'));
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    await settle(fixture);
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
    expect(remembersNarrow(boot)).toBeUndefined();

    await click(fixture, narrowButton(fixture));
    expect(popup('[data-value="shop"]')?.getAttribute('aria-selected')).toBe('false');
    await click(fixture, popup('[data-value="shop"]'));
    await click(fixture, popup('[data-action="show"]'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=shop');
    expect(remembersNarrow(boot)).toEqual({ c1: 'shop' });

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-choice="c2"]'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c2');
    expect(narrowButton(fixture)?.textContent?.trim()).toBe('All but system');

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-choice="c1"]'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=shop');
  });

  it('keeps a chosen name that is not there, marked, and adds all that a search found', async () => {
    const { fixture } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list?cluster=c1&namespaces=gone');
    await click(fixture, narrowButton(fixture));
    expect(popup('[data-value="gone"]')?.getAttribute('aria-selected')).toBe('true');
    expect(popup('[data-value="gone"]')?.textContent).toContain('not found');
    const search = popup<HTMLInputElement>('input');
    if (search === null) {
      throw new Error('no search field');
    }
    search.value = 'sh';
    search.dispatchEvent(new Event('input'));
    await settle(fixture);
    await click(fixture, popup('.found'));
    await click(fixture, popup('[data-action="show"]'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=gone,shop');
  });

  it('keeps a tab on what it showed when another window changes the choice', async () => {
    const { fixture, boot } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list');
    const sections = { 'kube/resources': { value: 'c1', narrowed: { c1: 'shop' } } };
    localStorage.setItem(storageKey(boot), JSON.stringify({ v: 1, sections }));

    await click(fixture, branch(fixture));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');

    await go(fixture, '/f/kube.node.list?cluster=c2');
    await go(fixture, '/f/kube.pod.list?cluster=c1');
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
  });

  it('dims the choice on a screen without it and does not bring back what was left behind', async () => {
    const { fixture, boot } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list?cluster=c1&namespaces=data');
    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-link="edit"]'));
    expect(narrowButton(fixture)?.classList).toContain('dimmed');
    expect(narrowButton(fixture)?.textContent?.trim()).toBe('data');

    await click(fixture, narrowButton(fixture));
    await click(fixture, popup('[data-value=""]'));
    await click(fixture, popup('[data-action="show"]'));
    expect(url()).toBe('/f/kube.cluster.edit?id=c1');
    expect(remembersNarrow(boot)).toEqual({});

    await click(fixture, link(fixture, 'kube.pod.list'));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
  });

  it('names above the screen what is shown alone, and drops the choice on "Show all"', async () => {
    const boot = clusterBoot(NARROWED);
    const sections = {
      'kube/resources': { value: 'c1', narrowed: { c1: 'a,b,c,d,e,f,g' } },
    };
    localStorage.setItem(storageKey(boot), JSON.stringify({ v: 1, sections }));
    const { fixture } = await render(CLUSTERS, NARROWED);
    await go(fixture, '/f/kube.pod.list');
    expect(url()).toBe('/f/kube.pod.list?cluster=c1&namespaces=a,b,c,d,e,f,g');
    expect(shownLine(fixture)).toBe('Shown only: a, b, c, d, e and 2 more');

    await click(fixture, showAll(fixture));
    expect(url()).toBe('/f/kube.pod.list?cluster=c1');
    expect(remembersNarrow(boot)).toEqual({});
    expect(shownLine(fixture)).toBe('');
    expect(showAll(fixture)).toBeNull();
    expect(document.activeElement).toBe(narrowButton(fixture));
  });

  it('has no such line for all namespaces or on a screen without the choice', async () => {
    const { fixture } = await render(CLUSTERS, NARROWED);
    for (const address of [
      '/f/kube.pod.list?cluster=c1',
      '/f/kube.pod.list?cluster=c1&namespaces=*',
      '/f/kube.node.list?cluster=c1&namespaces=data',
    ]) {
      await go(fixture, address);
      expect(shownLine(fixture)).toBe('');
      expect(showAll(fixture)).toBeNull();
    }
  });

  it('lets the second choice reach a list of the section that is not in its menu', async () => {
    const { fixture } = await render(CLUSTERS, REACHING);
    await go(fixture, `${CUSTOM}&namespaces=data`);
    expect(narrowButton(fixture)?.classList).not.toContain('dimmed');
    expect(narrowButton(fixture)?.textContent?.trim()).toBe('data');
    expect(shownLine(fixture)).toBe('Shown only: data');
  });

  it('completes such a list with what was in effect where it was followed from', async () => {
    const { fixture } = await render(CLUSTERS, REACHING);
    TestBed.inject(Router).setUpLocationChangeListener();
    await go(fixture, NODES);
    await go(fixture, `${PODS}&namespaces=data`);
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
    await followTo(fixture, CUSTOM);
    expect(url()).toBe(`${CUSTOM}&namespaces=data`);
    expect(navigate).toHaveBeenCalledWith(`${CUSTOM}&namespaces=data`, { replaceUrl: true });

    await back(fixture);
    expect(url()).toBe(`${PODS}&namespaces=data`);
    await back(fixture);
    expect(url()).toBe(NODES);
  });

  it('completes such a list with the remembered names when the tab has shown nothing', async () => {
    const boot = clusterBoot(REACHING);
    const sections = { 'kube/resources': { value: 'c1', narrowed: { c1: 'shop' } } };
    localStorage.setItem(storageKey(boot), JSON.stringify({ v: 1, sections }));
    const { fixture } = await render(CLUSTERS, REACHING);
    await go(fixture, CUSTOM);
    expect(url()).toBe(`${CUSTOM}&namespaces=shop`);
  });

  it('leaves the address of such a list alone for the default, whatever another tab shows', async () => {
    const { fixture } = await render(CLUSTERS, REACHING);
    await go(fixture, `${PODS}&namespaces=data`);
    await go(fixture, `${NODES}&_tab=2`);
    await followTo(fixture, CUSTOM);
    expect(url()).toBe(CUSTOM);
    expect(narrowButton(fixture)?.textContent?.trim()).toBe('All but system');
  });

  it('applies a new choice to the address of a list outside the menu', async () => {
    const { fixture, boot } = await render(CLUSTERS, REACHING);
    await go(fixture, `${CUSTOM}&namespaces=data`);
    await click(fixture, narrowButton(fixture));
    await click(fixture, popup('[data-value="shop"]'));
    await click(fixture, popup('[data-action="show"]'));
    expect(url()).toBe(`${CUSTOM}&namespaces=data,shop`);
    expect(remembersNarrow(boot)).toEqual({ c1: 'data,shop' });
  });

  it('keeps the entries of the menu as they were beside a list outside it', async () => {
    const { fixture } = await render(CLUSTERS, REACHING);
    await go(fixture, `${PODS}&namespaces=data`);
    await go(fixture, NODES);
    expect(url()).toBe(NODES);
    expect(narrowButton(fixture)?.classList).toContain('dimmed');
    expect(link(fixture, 'kube.node.list')?.getAttribute('href')).toBe(NODES);
  });
});

const KINDS = 'kube.custom.options';
const GROWN = 'kube/resources/custom';
const CERTIFICATES = 'certificates.cert-manager.io';
const ISSUERS = 'issuers.cert-manager.io';
const POSTGRES = 'clusters.postgresql.cnpg.io';

const SOURCES = 'gitrepositories.source.toolkit.fluxcd.io';

const PRODUCTION_KINDS: Choice[] = [
  { value: SOURCES, label: 'Git Repository', group: 'flux', to: 'kube.flux.list' },
  { value: CERTIFICATES, label: 'Certificate', group: 'cert-manager.io' },
  { value: ISSUERS, label: 'Issuer', group: 'cert-manager.io' },
  { value: POSTGRES, label: 'Cluster', group: 'postgresql.cnpg.io' },
];

const STAGING_KINDS: Choice[] = [{ value: ISSUERS, label: 'Issuer', group: 'cert-manager.io' }];

function listed(choices: Choice[]): Observable<Envelope<unknown>> {
  return of(okEnvelope({ data: choices, more: false }));
}

const GROWING = node(GROWN, 'kube.definition.list', {
  label: 'kube.menu.custom',
  growth: { func: KINDS, to: 'kube.custom.list', param: 'kind' },
  children: [node(`${GROWN}/definitions`, 'kube.definition.list', { scoped: true })],
});

async function renderGrown(
  production: Observable<Envelope<unknown>> = listed(PRODUCTION_KINDS),
): Promise<Rendered> {
  const rendered = await render(CLUSTERS, SWITCHER, [], [GROWING]);
  const { client } = rendered;
  const answers: Record<string, Observable<Envelope<unknown>>> = {
    c1: production,
    c2: listed(STAGING_KINDS),
  };
  const call = client.call.bind(client);
  jest.spyOn(client, 'call').mockImplementation((func, params, options) => {
    if (func !== KINDS) {
      return call(func, params, options);
    }
    const { scope } = params as OptionsQuery;
    return answers[String(scope?.['cluster'])] ?? NEVER;
  });
  return rendered;
}

function kindList(value: string, cluster = 'c1'): string {
  return `/f/kube.custom.list?cluster=${cluster}&kind=${value}`;
}

function kindRow(fixture: Fixture, value: string, func = 'kube.custom.list'): HTMLElement | null {
  return find(fixture, `phx-sidebar-item[data-key="${func}|${value}"] a`);
}

function groupHeader(fixture: Fixture, group: string): HTMLElement | null {
  return branchNamed(fixture, `${GROWN}/${group}`);
}

function openGroups(fixture: Fixture): (string | null | undefined)[] {
  const sidebar = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
  return [...(sidebar?.querySelectorAll('phx-sidebar-item.grown > .row > button.item') ?? [])]
    .filter((header) => header.getAttribute('aria-expanded') === 'true')
    .map((header) => header.querySelector('.label')?.textContent?.trim());
}

async function pickCluster(fixture: Fixture, value: string): Promise<void> {
  await click(fixture, find(fixture, 'keel-product-head .pick'));
  await click(fixture, popupItem(`[data-choice="${value}"]`));
}

describe('a branch of the menu that grows', () => {
  beforeEach(() => localStorage.clear());

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it('keeps one group open at most, and forgets it when the branch is left', async () => {
    const { fixture } = await renderGrown();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, branchNamed(fixture, GROWN));
    expect(openGroups(fixture)).toEqual([]);

    await click(fixture, groupHeader(fixture, 'cert-manager.io'));
    expect(openGroups(fixture)).toEqual(['cert-manager.io']);
    await click(fixture, groupHeader(fixture, 'postgresql.cnpg.io'));
    expect(openGroups(fixture)).toEqual(['postgresql.cnpg.io']);

    await click(fixture, branchNamed(fixture, WORKLOADS));
    await click(fixture, branchNamed(fixture, GROWN));
    expect(openGroups(fixture)).toEqual([]);
  });

  it('marks the kind of the address, also under its object, else "Definitions"', async () => {
    const { fixture } = await renderGrown();
    await go(fixture, kindList(CERTIFICATES));
    expect(openBranches(fixture)).toEqual([GROWN]);
    expect(openGroups(fixture)).toEqual(['cert-manager.io']);
    expect(kindRow(fixture, CERTIFICATES)?.getAttribute('aria-current')).toBe('page');
    expect(kindRow(fixture, ISSUERS)?.getAttribute('aria-current')).toBeNull();

    await followTo(fixture, '/f/kube.custom.get?cluster=c1&id=web');
    expect(kindRow(fixture, CERTIFICATES)?.getAttribute('aria-current')).toBe('page');

    await go(fixture, kindList('gone.example.com'));
    expect(link(fixture, 'kube.definition.list')?.getAttribute('aria-current')).toBe('page');
    expect(openGroups(fixture)).toEqual([]);
  });

  it('changes the list in the one tab of the branch from one kind to another', async () => {
    const { fixture } = await renderGrown();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, branchNamed(fixture, GROWN));
    await click(fixture, groupHeader(fixture, 'cert-manager.io'));
    await click(fixture, kindRow(fixture, CERTIFICATES));
    expect(url()).toBe(kindList(CERTIFICATES));
    await click(fixture, kindRow(fixture, ISSUERS));
    expect(url()).toBe(kindList(ISSUERS));
    expect(tabIds()).toEqual(['/kube/resources/kube.custom.list']);
  });

  it('marks a list of its own in the branch only with the kind, and drops the kind there', async () => {
    const { fixture } = await renderGrown();
    const own = `/f/kube.flux.list?cluster=c1&kind=${SOURCES}`;
    await go(fixture, own);
    expect(openBranches(fixture)).toEqual([GROWN]);
    expect(openGroups(fixture)).toEqual(['flux']);
    expect(kindRow(fixture, SOURCES, 'kube.flux.list')?.getAttribute('aria-current')).toBe('page');
    expect(link(fixture, 'kube.flux.list')?.getAttribute('aria-current')).toBeNull();

    await click(fixture, branchNamed(fixture, FLUX));
    await click(fixture, link(fixture, 'kube.flux.list'));
    expect(url()).toBe('/f/kube.flux.list?cluster=c1');
    expect(openBranches(fixture)).toEqual([FLUX]);
    expect(link(fixture, 'kube.flux.list')?.getAttribute('aria-current')).toBe('page');

    await click(fixture, branchNamed(fixture, GROWN));
    await click(fixture, groupHeader(fixture, 'flux'));
    await click(fixture, kindRow(fixture, SOURCES, 'kube.flux.list'));
    expect(url()).toBe(own);
    expect(tabIds()).toEqual(['/kube/resources/kube.flux.list']);
  });

  it('opens the growing branch while its list is awaited, and the static one if it has no such kind', async () => {
    const slow = new Subject<Envelope<unknown>>();
    const { fixture } = await renderGrown(slow);
    await go(fixture, `/f/kube.flux.list?cluster=c1&kind=${SOURCES}`);
    expect(openBranches(fixture)).toEqual([GROWN]);
    expect(find(fixture, '.growing')).not.toBeNull();
    expect(link(fixture, 'kube.flux.list')?.getAttribute('aria-current')).toBeNull();

    slow.next(okEnvelope({ data: STAGING_KINDS, more: false }));
    await settle(fixture);
    expect(openBranches(fixture)).toEqual([FLUX]);
    expect(link(fixture, 'kube.flux.list')?.getAttribute('aria-current')).toBe('page');
  });

  it('keeps the kind on a cluster that has it, else goes to "Definitions"', async () => {
    const { fixture } = await renderGrown();
    await go(fixture, kindList(ISSUERS, 'c2'));
    await go(fixture, kindList(CERTIFICATES));
    await pickCluster(fixture, 'c2');
    expect(url()).toBe('/f/kube.definition.list?cluster=c2');

    await pickCluster(fixture, 'c1');
    await click(fixture, groupHeader(fixture, 'cert-manager.io'));
    await click(fixture, kindRow(fixture, ISSUERS));
    expect(tabIds()).toEqual([
      '/kube/resources/kube.custom.list',
      '/kube/resources/kube.custom.list?_tab=2',
    ]);
    await pickCluster(fixture, 'c2');
    expect(url()).toBe(`${kindList(ISSUERS, 'c2')}&_tab=2`);
  });

  it('takes nothing from a late answer of the cluster that was left', async () => {
    const slow = new Subject<Envelope<unknown>>();
    const { fixture } = await renderGrown(slow);
    await go(fixture, kindList(ISSUERS));
    expect(find(fixture, '.growing')).not.toBeNull();
    await go(fixture, kindList(ISSUERS, 'c2'));
    slow.next(okEnvelope({ data: PRODUCTION_KINDS, more: false }));
    await settle(fixture);
    expect(kindRow(fixture, ISSUERS)).not.toBeNull();
    expect(kindRow(fixture, CERTIFICATES)).toBeNull();
    expect(find(fixture, '.growing')).toBeNull();
  });

  it('finds a kind and opens that one', async () => {
    const { fixture } = await renderGrown();
    await go(fixture, '/f/kube.node.list');
    await type(fixture, 'issuer');
    const found = find(fixture, `keel-menu-hits a[href="${kindList(ISSUERS)}"]`);
    expect(found?.querySelector('.place')?.textContent).toBe('Kubernetes, cert-manager.io');
    await click(fixture, found);
    expect(url()).toBe(kindList(ISSUERS));
  });
});
