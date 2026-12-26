import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { NavigationStart, Router } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuItem, BootSwitcher, Choice } from '@globalart/keel/meta';
import { KeelLayoutComponent, KeelWorkspace, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient, okEnvelope } from '@globalart/keel/testing';
import { PhxTabsService } from '@globalart/phoenix-ui';
import { filter } from 'rxjs';

const BOOT = resolve(__dirname, '../../../../../../contracts/fixtures/boot.json');
const OPTIONS = 'kube.cluster.options';

const MESSAGES = {
  keel: { shell: { menu: { all: 'All sections', none: 'Nothing to choose' } } },
  kube: {
    menu: { title: 'Kubernetes', cluster: 'Cluster', workloads: 'Workloads', flux: 'Flux' },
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

const CLUSTERS: Choice[] = [
  { value: 'c1', label: 'production', tone: 'success' },
  { value: 'c2', label: 'staging', tone: 'warning', absent: ['kube/resources/flux'] },
];

function node(path: string, func: string, extra: Partial<BootMenuItem> = {}): BootMenuItem {
  return { path, func, label: `${func}.title`, ...extra };
}

function section(switcher: BootSwitcher): BootMenuItem {
  return node('kube/resources', 'kube.node.list', {
    label: 'kube.menu.title',
    icon: 'cloud',
    own_menu: true,
    switcher,
    children: [
      node('kube/resources/nodes', 'kube.node.list', { scoped: true }),
      node('kube/resources/workloads', 'kube.pod.list', {
        label: 'kube.menu.workloads',
        children: [node('kube/resources/workloads/pods', 'kube.pod.list', { scoped: true })],
      }),
      node('kube/resources/flux', 'kube.flux.list', {
        label: 'kube.menu.flux',
        children: [node('kube/resources/flux/sources', 'kube.flux.list', { scoped: true })],
      }),
    ],
  });
}

function clusterBoot(switcher: BootSwitcher): Boot {
  const boot = JSON.parse(readFileSync(BOOT, 'utf8')) as Boot;
  const [first] = boot.products;
  boot.products.push({ ...first, id: 'kube' });
  boot.menu.push({
    id: 'kube',
    product: 'kube',
    label: 'kube.menu.title',
    icon: 'cloud',
    items: [section(switcher)],
  });
  return boot;
}

function storageKey(boot: Boot): string {
  return `keel.menu.v1.${boot.principal?.id}`;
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
): Promise<Rendered> {
  const boot = clusterBoot(switcher);
  const client = new KeelMockClient({
    boot,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { [OPTIONS]: okEnvelope({ data: choices, more: false }) },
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

function find(fixture: Fixture, selector: string): HTMLElement | null {
  const sidebar = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
  return sidebar?.querySelector<HTMLElement>(selector) ?? null;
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

function tabIds(): string[] {
  return TestBed.inject(PhxTabsService)
    .tabs()
    .map((tab) => tab.id);
}

function popupItem(selector: string): HTMLElement | null {
  return document.body.querySelector<HTMLElement>(`phx-dropdown-item${selector}`);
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
    expect(fixture.nativeElement.querySelector('phx-tab-group.section-tabs')).toBeNull();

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
    localStorage.setItem(
      storageKey(boot),
      JSON.stringify({ v: 1, sections: { 'kube/resources': { value: 'gone', branches: {} } } }),
    );
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    expect(chosen(fixture)).toBe('production');
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c1');
    expect(remembered(boot)).toBe('c1');
  });

  it('without a choice disables the scoped entries and opens the list of all', async () => {
    const { fixture } = await render([]);
    await go(fixture, '/f/hosting.site.list');
    await click(fixture, link(fixture, 'kube.node.list'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.cluster.list');
    expect(chosen(fixture)).toBe('Cluster');
    expect(link(fixture, 'kube.node.list')?.getAttribute('aria-disabled')).toBe('true');
  });

  it('brings back what the person left on the product, without navigating when it is open', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list?cluster=c1&page=2');
    await go(fixture, '/f/hosting.site.list');
    await click(fixture, link(fixture, 'kube.node.list'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.pod.list?cluster=c1&page=2');

    await click(fixture, find(fixture, 'keel-product-head .back'));
    const started = jest.fn();
    TestBed.inject(Router)
      .events.pipe(filter((event) => event instanceof NavigationStart))
      .subscribe(started);
    await click(fixture, link(fixture, 'kube.node.list'));
    expect(started).not.toHaveBeenCalled();
    expect(find(fixture, 'keel-product-head')).not.toBeNull();
  });

  it('keeps "All clusters" in the tab of the product and opens the first scoped entry from it', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-link="all"]'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.cluster.list');
    expect(tabIds()).toEqual(['/kube/resources']);
    expect(find(fixture, 'keel-product-head')).not.toBeNull();
    expect(find(fixture, 'phx-sidebar-item [aria-current="page"]')).toBeNull();

    await click(fixture, find(fixture, 'keel-product-head .pick'));
    await click(fixture, popupItem('[data-choice="c2"]'));
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c2');
    expect(tabIds()).toEqual(['/kube/resources']);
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
    expect(tabIds()).toEqual(['/kube/resources']);
  });

  it('keeps the general menu when another item is clicked over a product screen', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, find(fixture, 'keel-product-head .back'));
    jest.spyOn(TestBed.inject(Router), 'navigateByUrl').mockResolvedValue(true);
    await click(fixture, link(fixture, 'hosting.site.list'));
    expect(find(fixture, 'keel-product-head')).toBeNull();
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

  it('shows the general menu on "All sections" until the next navigation', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.node.list');
    await click(fixture, find(fixture, 'keel-product-head .back'));
    expect(find(fixture, 'keel-product-head')).toBeNull();
    expect(link(fixture, 'hosting.site.list')).not.toBeNull();
    expect(TestBed.inject(Router).url).toBe('/f/kube.node.list?cluster=c1');

    await go(fixture, '/f/kube.pod.list');
    expect(find(fixture, 'keel-product-head')).not.toBeNull();
  });

  it('keeps a branch as the person left it', async () => {
    const { fixture } = await render();
    await go(fixture, '/f/kube.pod.list');
    await click(fixture, branch(fixture));
    expect(branch(fixture)?.getAttribute('aria-expanded')).toBe('false');
    await click(fixture, find(fixture, 'keel-product-head .back'));
    await click(fixture, link(fixture, 'kube.node.list'));
    expect(branch(fixture)?.getAttribute('aria-expanded')).toBe('false');
  });
});
