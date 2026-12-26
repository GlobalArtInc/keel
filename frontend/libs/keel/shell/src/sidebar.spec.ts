import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n, KeelProblems, type Problem } from '@globalart/keel/client';
import type { Boot, BootMenuItem, Level } from '@globalart/keel/meta';
import {
  KeelLayoutComponent,
  KeelRailComponent,
  brandOf,
  keelProviders,
  levelKey,
  levelLabel,
  sidebarOf,
} from '@globalart/keel/shell';
import { KeelMockClient, okEnvelope, type CannedAnswer } from '@globalart/keel/testing';
import { PhxSidebarComponent } from '@globalart/phoenix-ui';
import { problemKeysOf, sectionEntryOf, sectionOf } from './layout/sidebar';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

const MESSAGES = {
  menu: {
    dns: 'DNS',
    hosting: 'Hosting',
    mail: 'Mail',
    access: 'Users and access',
    monitor: 'Monitoring',
    system: 'System',
  },
  product: {
    dns: { brand: 'KeelDNS', level: { reseller: 'Partner' } },
    panel: { brand: 'KeelPanel' },
  },
  dns: { zone: { list: { title: 'Zones' } } },
  hosting: { site: { list: { title: 'Sites' } } },
  mail: { section: { title: 'Mail' }, box: { list: { title: 'Mailboxes' } } },
  keel: {
    brand: 'Keel',
    level: { reseller: 'Reseller', owner: 'Owner' },
    account: { list: { title: 'Accounts' } },
    principal: { list: { title: 'Principals' } },
    product: { list: { title: 'Products' } },
    doctor: { run: { title: 'Health' } },
    logs: { stream: { title: 'Log' } },
    menu: {
      users: 'Users',
      access: 'Access',
      logs: 'Logs',
      settings: 'Settings',
      install: 'Installation',
    },
  },
};

function load(name: string): Boot {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as Boot;
}

function twoProducts(): Boot {
  return load('boot.json');
}

function noProduct(): Boot {
  return load('boot-none.json');
}

function oneProduct(): Boot {
  const boot = twoProducts();
  const [dns] = boot.products;
  boot.products = [dns];
  boot.brand = dns.brand;
  boot.menu = boot.menu.filter((group) => group.product !== 'panel');
  return boot;
}

function withoutVisibleItem(): Boot {
  const boot = twoProducts();
  boot.menu = boot.menu.filter((group) => group.product !== 'panel');
  return boot;
}

function withSecondGroup(): Boot {
  const boot = twoProducts();
  boot.menu.push({
    id: 'mail',
    product: 'panel',
    label: 'menu.mail',
    icon: 'mail',
    items: [
      { path: 'mail/boxes', label: 'mail.box.list.title', func: 'mail.box.list', kind: 'list' },
    ],
  });
  return boot;
}

async function render(
  boot: Boot,
  answers: Record<string, CannedAnswer> = {},
): Promise<ComponentFixture<KeelLayoutComponent>> {
  const client = new KeelMockClient({
    boot,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers,
  });
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelLayoutComponent);
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
  return fixture;
}

interface ShownGroup {
  id: string;
  label: string | null;
  items: string[];
}

function groupsOf(fixture: ComponentFixture<unknown>): ShownGroup[] {
  const element: HTMLElement = fixture.nativeElement;
  return [...element.querySelectorAll<HTMLElement>('phx-sidebar-group.group')].map((group) => ({
    id: group.dataset['group'] ?? '',
    label: group.querySelector(':scope > [role="group"]')?.getAttribute('aria-label') ?? null,
    items: [...group.querySelectorAll('phx-sidebar-item a')].map(
      (item) => `${item.querySelector('.label')?.textContent} ${item.getAttribute('href')}`,
    ),
  }));
}

function brandShown(fixture: ComponentFixture<unknown>): {
  alt: string | null;
  text: string | null;
} {
  const element: HTMLElement = fixture.nativeElement;
  const logo = element.querySelector('phx-brand-logo');
  return {
    alt: logo?.querySelector('img')?.getAttribute('alt') ?? null,
    text: logo?.querySelector('.brand')?.textContent?.trim() ?? null,
  };
}

function levelShown(fixture: ComponentFixture<unknown>): string | null {
  const rail = fixture.debugElement.query(By.directive(KeelRailComponent))
    .componentInstance as KeelRailComponent;
  return rail.level();
}

const LIST_TAB: BootMenuItem = {
  path: 'mail/boxes/list',
  label: 'mail.box.list.title',
  func: 'mail.box.list',
  kind: 'list',
};
const LOG_TAB: BootMenuItem = {
  path: 'mail/boxes/log',
  label: 'keel.logs.stream.title',
  func: 'keel.logs.stream',
  kind: 'list',
  icon: 'history',
};

function withSection(tabs: BootMenuItem[]): Boot {
  const boot = twoProducts();
  boot.menu.push({
    id: 'mail',
    product: 'panel',
    label: 'menu.mail',
    icon: 'mail',
    items: [
      {
        path: 'mail/boxes',
        label: 'mail.section.title',
        func: tabs[0].func,
        kind: 'list',
        icon: 'mail',
        children: tabs,
      },
    ],
  });
  return boot;
}

function tabStrip(fixture: ComponentFixture<unknown>): HTMLElement | null {
  const element: HTMLElement = fixture.nativeElement;
  return element.querySelector<HTMLElement>('phx-tab-group.section-tabs');
}

function activeFuncs(fixture: ComponentFixture<unknown>): string[] {
  const sidebar: HTMLElement | null = (fixture.nativeElement as HTMLElement).querySelector(
    'phx-sidebar',
  );
  return [...(sidebar?.querySelectorAll<HTMLElement>('phx-sidebar-item.active') ?? [])].map(
    (item) => item.dataset['func'] ?? '',
  );
}

const MAIN_DNS: ShownGroup = { id: 'main', label: 'KeelDNS', items: ['Zones /f/dns.zone.list'] };
const MAIN_UNDER_PLATFORM: ShownGroup = {
  id: 'main',
  label: 'KeelPanel',
  items: ['Zones /f/dns.zone.list'],
};
const MAIN_BOTH: ShownGroup = {
  id: 'main',
  label: 'KeelPanel',
  items: ['Zones /f/dns.zone.list', 'Sites /f/hosting.site.list'],
};
const MONITOR: ShownGroup = {
  id: 'monitor',
  label: 'Monitoring',
  items: ['Logs /f/keel.logs.stream', 'Health /f/keel.doctor.run'],
};
const SETTINGS = 'Settings /f/settings.list';
const USERS = 'Users /f/keel.principal.list';
const SYSTEM: ShownGroup = { id: 'system', label: 'System', items: [USERS, SETTINGS] };
const INSTALL: ShownGroup = {
  id: 'system',
  label: 'System',
  items: ['Access /f/keel.principal.list', 'Installation /f/keel.component.list'],
};

function entry(path: string, func: string, order?: number): BootMenuItem {
  return {
    path,
    label: `${func}.title`,
    func,
    kind: 'list',
    ...(order === undefined ? {} : { order }),
  };
}

function ordered(): Boot {
  const boot = twoProducts();
  boot.menu = [
    {
      id: 'dns',
      product: 'dns',
      label: 'menu.dns',
      icon: 'globe',
      items: [entry('dns/zones', 'dns.zone', 45), entry('dns/tail', 'dns.tail', 10)],
    },
    {
      id: 'hosting',
      product: 'panel',
      label: 'menu.hosting',
      icon: 'server',
      items: [
        entry('panel/mail', 'panel.mail', 50),
        entry('panel/web', 'panel.web', 10),
        entry('panel/db', 'panel.db', 40),
        entry('panel/plain', 'panel.plain'),
      ],
    },
    {
      id: 'extra',
      product: 'panel',
      label: 'menu.extra',
      icon: 'server',
      items: [entry('panel/extra', 'panel.extra', 10)],
    },
  ];
  return boot;
}

describe('the sidebar rule', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('one product shows its items as the main block, then one block of access and system, under the product brand', async () => {
    const fixture = await render(oneProduct());
    expect(groupsOf(fixture)).toEqual([MAIN_DNS, SYSTEM]);
    expect(brandShown(fixture)).toEqual({ alt: null, text: 'KeelDNS' });
    const glyph = fixture.nativeElement.querySelector('phx-brand-logo .mark .glyph') as HTMLElement;
    expect(glyph.style.getPropertyValue('--keel-brand-mark')).toBe('url("/brand/dns/mark.svg")');
    expect(levelShown(fixture)).toBe('Partner');
  });

  it('a brand without a mark shows its logo picture and the initial in the collapsed menu', async () => {
    const boot = oneProduct();
    delete boot.brand.mark;
    const fixture = await render(boot);
    expect(brandShown(fixture)).toEqual({ alt: 'KeelDNS', text: null });
    expect(fixture.nativeElement.querySelector('phx-brand-logo img')?.getAttribute('src')).toBe(
      '/brand/dns/logo.svg',
    );
    expect(fixture.nativeElement.querySelector('phx-brand-logo .mark')?.textContent?.trim()).toBe(
      'K',
    );
  });

  it('no caption is printed, every block keeps its accessible name and is divided from the one before and the sidebar is packed', async () => {
    const fixture = await render(twoProducts());
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelectorAll('phx-sidebar .eyebrow')).toHaveLength(0);
    const groups = [...element.querySelectorAll<HTMLElement>('phx-sidebar-group.group')];
    expect(groups.map((group) => group.classList.contains('divided'))).toEqual([true, true]);
    expect(groupsOf(fixture).map((group) => group.label)).toEqual(['KeelPanel', 'System']);
    const sidebar = fixture.debugElement.query(By.directive(PhxSidebarComponent))
      .componentInstance as PhxSidebarComponent;
    expect(sidebar.density()).toBe('compact');
  });

  it('two products share the main block, the platform brand heads the sidebar and no product heading is drawn', async () => {
    const boot = twoProducts();
    boot.menu.reverse();
    const fixture = await render(boot);
    expect(groupsOf(fixture)).toEqual([MAIN_BOTH, SYSTEM]);
    expect(brandShown(fixture)).toEqual({ alt: null, text: 'KeelPanel' });
    expect(fixture.nativeElement.querySelector('phx-brand-logo img')).toBeNull();
    expect(fixture.nativeElement.querySelector('phx-sidebar-group.section')).toBeNull();
    expect(levelShown(fixture)).toBe('Reseller');
  });

  it('the main block is ordered by order, then by the product order of the boot, then by the order inside the group', () => {
    const label = (key: string) => key;
    const funcs = (boot: Boot) => sidebarOf(boot, label)[0].items.map((item) => item.func);
    expect(funcs(ordered())).toEqual([
      'panel.plain',
      'dns.tail',
      'panel.web',
      'panel.extra',
      'panel.db',
      'dns.zone',
      'panel.mail',
    ]);
    const swapped = ordered();
    swapped.products.reverse();
    expect(funcs(swapped)).toEqual([
      'panel.plain',
      'panel.web',
      'panel.extra',
      'dns.tail',
      'panel.db',
      'dns.zone',
      'panel.mail',
    ]);
  });

  it('the platform groups make the monitor block and a system block of access then system whatever the order of the boot', async () => {
    const boot = noProduct();
    boot.menu.reverse();
    const fixture = await render(boot);
    expect(groupsOf(fixture)).toEqual([MONITOR, INSTALL]);
    expect(brandShown(fixture)).toEqual({ alt: null, text: 'Keel' });
    expect(levelShown(fixture)).toBe('Owner');
  });

  it('a block without a visible item is left out, so a user without monitor and system sees one divider at most', async () => {
    const boot = oneProduct();
    boot.menu = boot.menu.filter((group) => group.id !== 'system');
    const fixture = await render(boot);
    expect(groupsOf(fixture)).toEqual([
      MAIN_DNS,
      { id: 'system', label: 'Users and access', items: [USERS] },
    ]);
    const lone = noProduct();
    lone.menu = lone.menu.filter((group) => group.id === 'access');
    expect(sidebarOf(lone, (key) => key).map((group) => group.id)).toEqual(['system']);
  });

  it('a product with no visible item adds nothing to the main block', async () => {
    const fixture = await render(withoutVisibleItem());
    expect(groupsOf(fixture)).toEqual([MAIN_UNDER_PLATFORM, SYSTEM]);
    expect(brandShown(fixture)).toEqual({ alt: null, text: 'KeelPanel' });
  });

  it('a platform group of an unknown id follows the system block instead of vanishing', () => {
    const boot = noProduct();
    boot.menu.push({
      id: 'extra',
      product: null,
      label: 'menu.extra',
      icon: 'puzzle',
      items: [entry('extra/one', 'extra.one')],
    });
    const items = sidebarOf(boot, (key) => key).find((group) => group.id === 'system')?.items;
    expect(items?.map((item) => item.func)).toEqual([
      'keel.principal.list',
      'keel.component.list',
      'extra.one',
    ]);
  });

  it('the level label key switches between product.<id>.level.* and keel.level.*', () => {
    const one = oneProduct();
    const two = twoProducts();
    const level: Level = 'reseller';
    expect(levelKey(one.products, level)).toBe('product.dns.level.reseller');
    expect(levelKey(two.products, level)).toBe('keel.level.reseller');
    expect(levelKey([], 'owner')).toBe('keel.level.owner');
    const label = (key: string) => `<${key}>`;
    expect(levelLabel(one.products, level, MESSAGES, label)).toBe('Partner');
    expect(levelLabel(one.products, 'admin', MESSAGES, label)).toBe('<keel.level.admin>');
    expect(levelLabel(two.products, level, MESSAGES, label)).toBe('Reseller');
  });

  it('sidebarOf and brandOf are pure over the boot payload', () => {
    const label = (key: string) => key;
    const shape = (boot: Boot) =>
      sidebarOf(boot, label).map((group) => [group.id, group.label, group.items.length]);
    expect(shape(noProduct())).toEqual([
      ['monitor', 'menu.monitor', 2],
      ['system', 'menu.system', 2],
    ]);
    expect(shape(oneProduct())).toEqual([
      ['main', 'product.dns.brand', 1],
      ['system', 'menu.system', 2],
    ]);
    expect(shape(withSecondGroup())).toEqual([
      ['main', 'product.panel.brand', 3],
      ['system', 'menu.system', 2],
    ]);
    const empty = twoProducts();
    empty.menu = [];
    expect(sidebarOf(empty, label)).toEqual([]);
    expect(brandOf({ name: 'keel.brand', hue: 264, chroma: 0.18 }, () => 'keel')).toEqual({
      name: 'keel',
      logo: null,
      mark: null,
      initial: 'K',
    });
    const marked = { name: 'x', logo: '/brand/logo.svg', mark: '/brand/mark.svg' };
    expect(brandOf({ ...marked, hue: 1, chroma: 0.1 }, () => '')).toEqual({
      name: '',
      logo: '/brand/logo.svg',
      mark: '/brand/mark.svg',
      initial: '',
    });
  });
});

describe('the sections of the menu', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a section shows as one item with its own label, linked to its first tab', async () => {
    const fixture = await render(withSection([LIST_TAB, LOG_TAB]));
    const main = groupsOf(fixture).find((group) => group.id === 'main');
    expect(main?.items).toContain('Mail /f/mail.box.list');
  });

  it('a section is active on the function of any of its tabs', async () => {
    const fixture = await render(withSection([LIST_TAB, LOG_TAB]));
    await TestBed.inject(Router).navigateByUrl('/f/keel.logs.stream');
    fixture.detectChanges();
    expect(activeFuncs(fixture)).toEqual(['mail.box.list']);
  });

  it('two or more tabs show a tab strip above the screen with the open tab selected', async () => {
    const fixture = await render(withSection([LIST_TAB, LOG_TAB]));
    await TestBed.inject(Router).navigateByUrl('/f/keel.logs.stream');
    fixture.detectChanges();
    const strip = tabStrip(fixture);
    const labels = [...(strip?.querySelectorAll('button[role="tab"]') ?? [])].map(
      (tab) => tab.textContent?.trim() ?? '',
    );
    expect(labels).toEqual(['Mailboxes', 'Log']);
    expect(strip?.querySelector('.tab_active')?.textContent?.trim()).toBe('Log');
  });

  it('a section entry shows the problem count of its tabs summed', async () => {
    const problem = (key: string): Problem => ({
      id: key,
      key,
      subject: key,
      severity: 'warning',
      params: null,
      source: 'test',
      count: 1,
      open: true,
      raisedAt: '2026-12-23T00:00:00Z',
      updatedAt: '2026-12-23T00:00:00Z',
    });
    const boot = withSection([
      { ...LIST_TAB, badge: { problem: 'mail.quota' } },
      { ...LOG_TAB, badge: { problem: 'mail.cert' } },
    ]);
    const open = [problem('mail.quota'), problem('mail.quota'), problem('mail.cert')];
    const fixture = await render(boot, {
      'notify.problem.list': okEnvelope({ data: open, more: false }),
    });
    await TestBed.inject(KeelProblems).refresh();
    fixture.detectChanges();
    const entry = (fixture.nativeElement as HTMLElement).querySelector(
      'phx-sidebar-item[data-func="mail.box.list"] .badge',
    );
    expect(entry?.textContent?.trim()).toBe('3');
  });

  it('a function inside a branch belongs to the top section, whose item sums every entry', () => {
    const boot = withSection([
      LIST_TAB,
      {
        path: 'mail/boxes/more',
        label: 'mail.more',
        func: LOG_TAB.func,
        children: [{ ...LOG_TAB, badge: { problem: 'mail.cert' } }],
      },
    ]);
    expect(sectionOf(boot.menu, LOG_TAB.func)?.path).toBe('mail/boxes');
    const groups = sidebarOf(boot, (key) => key);
    const found = sectionEntryOf(groups, LOG_TAB.func);
    expect(found?.func).toBe(LIST_TAB.func);
    expect(found === null ? [] : problemKeysOf(found)).toEqual(['mail.cert']);
  });

  it('a single tab shows no strip', async () => {
    const fixture = await render(withSection([LIST_TAB]));
    await TestBed.inject(Router).navigateByUrl('/f/mail.box.list');
    fixture.detectChanges();
    expect(tabStrip(fixture)).toBeNull();
  });

  it.each([
    ['/f/mail.box.list', '/f/keel.logs.stream'],
    ['/f/mail.box.list?_tab=2', '/f/keel.logs.stream?_tab=2'],
  ])(
    'a click on a tab of %s navigates with replaceUrl inside the same workspace tab',
    async (from, to) => {
      const fixture = await render(withSection([LIST_TAB, LOG_TAB]));
      const router = TestBed.inject(Router);
      await router.navigateByUrl(from);
      fixture.detectChanges();
      const navigate = jest.spyOn(router, 'navigateByUrl').mockResolvedValue(true);
      const tabs = tabStrip(fixture)?.querySelectorAll<HTMLButtonElement>('button[role="tab"]');
      tabs?.[1]?.click();
      expect(navigate).toHaveBeenCalledWith(to, { replaceUrl: true });
    },
  );
});
