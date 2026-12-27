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
  SIDEBAR_STORAGE_KEY,
  brandOf,
  keelProviders,
  levelKey,
  levelLabel,
  menuEntries,
} from '@globalart/keel/shell';
import { KeelMockClient, okEnvelope, type CannedAnswer } from '@globalart/keel/testing';
import { PhxSidebarComponent } from '@globalart/phoenix-ui';
import { AREA_REST_MS } from './layout/layout.component';
import { problemKeysOf, sectionOf } from './layout/sidebar';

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
  hosting: { site: { list: { title: 'Sites' } }, service: { list: { title: 'Services' } } },
  mail: { section: { title: 'Boxes' }, box: { list: { title: 'Mailboxes' } } },
  notify: { problem: { list: { title: 'Problems' } } },
  settings: { list: { title: 'Settings' }, menu: { general: 'Parameters' } },
  keel: {
    brand: 'Keel',
    level: { reseller: 'Reseller', owner: 'Owner' },
    account: { list: { title: 'Accounts' } },
    component: { list: { title: 'Components' } },
    principal: { list: { title: 'Principals' } },
    product: { list: { title: 'Products' } },
    doctor: { run: { title: 'Health' } },
    logs: { stream: { title: 'Log' } },
    menu: {
      users: 'Users',
      principals: 'Principals',
      access: 'Access',
      server_log: 'Server log',
      settings: 'General',
      install: 'Installation',
    },
    shell: { areas: { account: 'Account' } },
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

function twoProductsWithHome(): Boot {
  return {
    ...twoProducts(),
    shortcuts: [{ screen: 'dns.zone.list', label: 'dns.zone.list.title', icon: 'globe' }],
  };
}

function oneProduct(): Boot {
  const boot = twoProducts();
  const [dns] = boot.products;
  boot.products = [dns];
  boot.brand = dns.brand;
  boot.menu = boot.menu.filter((group) => group.product !== 'panel');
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

function all(fixture: ComponentFixture<unknown>, selector: string): HTMLElement[] {
  const element: HTMLElement = fixture.nativeElement;
  return [...element.querySelectorAll<HTMLElement>(selector)];
}

function one(fixture: ComponentFixture<unknown>, selector: string): HTMLElement | null {
  return all(fixture, selector)[0] ?? null;
}

function groupsOf(fixture: ComponentFixture<unknown>): ShownGroup[] {
  const sidebar = one(fixture, 'phx-sidebar');
  const groups = sidebar?.querySelectorAll<HTMLElement>('phx-sidebar-group.group') ?? [];
  return [...groups].map((group) => ({
    id: group.dataset['group'] ?? '',
    label: group.querySelector(':scope > [role="group"]')?.getAttribute('aria-label') ?? null,
    items: [...group.querySelectorAll('phx-sidebar-item > .row > .item')].map(
      (item) =>
        `${item.querySelector('.label')?.textContent?.trim()} ${item.getAttribute('href') ?? '-'}`,
    ),
  }));
}

function stripOf(fixture: ComponentFixture<unknown>): string[] {
  return all(fixture, 'keel-areas a[data-area]').map((area) => area.dataset['area'] ?? '');
}

function headName(fixture: ComponentFixture<unknown>): string | null {
  return one(fixture, 'keel-menu-head h2')?.textContent?.trim() ?? null;
}

function brandShown(fixture: ComponentFixture<unknown>): {
  alt: string | null;
  text: string | null;
} {
  const logo = one(fixture, 'phx-brand-logo');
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

async function visit(fixture: ComponentFixture<unknown>, url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

function problem(key: string): Problem {
  return {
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
  };
}

async function raise(fixture: ComponentFixture<unknown>): Promise<void> {
  await TestBed.inject(KeelProblems).refresh();
  fixture.detectChanges();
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

const DNS_ZONES: ShownGroup = { id: 'dns', label: 'DNS', items: ['Zones /f/dns.zone.list'] };
const DNS_ACCOUNT: ShownGroup = {
  id: 'dns',
  label: 'DNS',
  items: [
    'Users -',
    'Principals /f/keel.principal.list',
    'Accounts /f/keel.account.list',
    'General -',
    'Parameters /f/settings.list',
  ],
};
const SERVER: ShownGroup = {
  id: 'monitor',
  label: 'Monitoring',
  items: ['Health /f/keel.doctor.run', 'Server log /f/keel.logs.stream'],
};
const SETTINGS: ShownGroup = {
  id: 'system',
  label: 'System',
  items: [
    'Access -',
    'Principals /f/keel.principal.list',
    'Accounts /f/keel.account.list',
    'Installation -',
    'Components /f/keel.component.list',
    'Products /f/keel.product.list',
  ],
};

describe('the sidebar rule', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('one area has no strip, the panel name in the head and Account under a line in its menu', async () => {
    const fixture = await render(oneProduct());
    expect(one(fixture, 'keel-areas')).toBeNull();
    expect(headName(fixture)).toBeNull();
    expect(groupsOf(fixture)).toEqual([DNS_ZONES, DNS_ACCOUNT]);
    expect(brandShown(fixture)).toEqual({ alt: null, text: 'KeelDNS' });
    const glyph = one(fixture, 'phx-brand-logo .mark .glyph');
    expect(glyph?.style.getPropertyValue('--keel-brand-mark')).toBe('url("/brand/dns/mark.svg")');
    expect(levelShown(fixture)).toBe('Partner');
  });

  it('a brand without a mark shows its logo picture and the initial in the collapsed menu', async () => {
    const boot = oneProduct();
    delete boot.brand.mark;
    const fixture = await render(boot);
    expect(brandShown(fixture)).toEqual({ alt: 'KeelDNS', text: null });
    expect(one(fixture, 'phx-brand-logo img')?.getAttribute('src')).toBe('/brand/dns/logo.svg');
    expect(one(fixture, 'phx-brand-logo .mark')?.textContent?.trim()).toBe('K');
  });

  it('no caption is printed, every block keeps its accessible name, a later one is divided and the sidebar is packed', async () => {
    const fixture = await render(oneProduct());
    expect(all(fixture, 'phx-sidebar .eyebrow')).toHaveLength(0);
    const groups = all(fixture, 'phx-sidebar-group.group');
    expect(groups.map((group) => group.classList.contains('divided'))).toEqual([false, true]);
    expect(groupsOf(fixture).map((group) => group.label)).toEqual(['DNS', 'DNS']);
    const sidebar = fixture.debugElement.query(By.directive(PhxSidebarComponent))
      .componentInstance as PhxSidebarComponent;
    expect(sidebar.density()).toBe('compact');
  });

  it('two products show the strip, the name of the open area and no brand in the head', async () => {
    const fixture = await render(twoProducts());
    expect(stripOf(fixture)).toEqual(['dns', 'hosting', 'account']);
    expect(headName(fixture)).toBe('DNS');
    expect(one(fixture, 'phx-brand-logo')).toBeNull();
    expect(one(fixture, 'phx-sidebar')?.getAttribute('data-menu')).toBe('dns');
    expect(groupsOf(fixture)).toEqual([DNS_ZONES]);
    expect(levelShown(fixture)).toBe('Reseller');
  });

  it('the platform makes Server and then Settings, access before system, whatever the order of the boot', async () => {
    const boot = noProduct();
    boot.menu.reverse();
    const fixture = await render(boot);
    expect(stripOf(fixture)).toEqual(['monitor', 'system']);
    expect(headName(fixture)).toBe('Monitoring');
    expect(groupsOf(fixture)).toEqual([SERVER]);
    expect(levelShown(fixture)).toBe('Owner');
    await visit(fixture, '/f/keel.component.list');
    expect(headName(fixture)).toBe('System');
    expect(groupsOf(fixture)).toEqual([SETTINGS]);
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

  it('brandOf is pure over the boot brand', () => {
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

describe('the counts of the menu', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a branch shows the problem count of its entries summed', async () => {
    const boot = withSection([
      { ...LIST_TAB, badge: { problem: 'mail.quota' } },
      { ...LOG_TAB, badge: { problem: 'mail.cert' } },
    ]);
    const open = [problem('mail.quota'), problem('mail.quota'), problem('mail.cert')];
    const fixture = await render(boot, {
      'notify.problem.list': okEnvelope({ data: open, more: false }),
    });
    await visit(fixture, '/f/mail.box.list');
    await raise(fixture);
    const badge = one(fixture, 'phx-sidebar-item[data-branch="mail/boxes"] > .row .badge');
    expect(badge?.textContent?.trim()).toBe('3');
  });

  it('a function inside a branch belongs to the top section, whose entry sums every one', () => {
    const boot = withSection([
      LIST_TAB,
      {
        path: 'mail/boxes/more',
        label: 'mail.more',
        func: LOG_TAB.func,
        children: [{ ...LOG_TAB, badge: { problem: 'mail.cert' } }],
      },
    ]);
    const section = sectionOf(boot.menu, LOG_TAB.func);
    expect(section?.path).toBe('mail/boxes');
    const [entry] = menuEntries(section === null ? [] : [section], (key) => key);
    expect(problemKeysOf(entry)).toEqual(['mail.cert']);
  });

  it('Server and the list of problems show all open problems, another entry its own', async () => {
    const boot = noProduct();
    const monitor = boot.menu.find((group) => group.id === 'monitor');
    monitor?.items.push(
      {
        path: 'monitor/problems',
        label: 'notify.problem.list.title',
        func: 'notify.problem.list',
        kind: 'list',
      },
      {
        path: 'monitor/services',
        label: 'hosting.service.list.title',
        func: 'hosting.service.list',
        kind: 'list',
        badge: { problem: 'hosting.service_down' },
      },
    );
    const open = [problem('hosting.service_down'), problem('mail.quota')];
    const fixture = await render(boot, {
      'notify.problem.list': okEnvelope({ data: open, more: false }),
    });
    await raise(fixture);
    const badgeOf = (func: string) =>
      one(fixture, `phx-sidebar-item[data-func="${func}"] .badge`)?.textContent?.trim();
    expect(one(fixture, 'a[data-area="monitor"] .count')?.textContent?.trim()).toBe('2');
    expect(one(fixture, 'a[data-area="system"] .count')).toBeNull();
    expect(badgeOf('notify.problem.list')).toBe('2');
    expect(badgeOf('hosting.service.list')).toBe('1');
  });
});

function menuFolded(fixture: ComponentFixture<unknown>): boolean | undefined {
  return one(fixture, 'phx-sidebar')?.classList.contains('compact');
}

function pin(fixture: ComponentFixture<unknown>): HTMLElement | null {
  return one(fixture, 'phx-sidebar button.pin');
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

describe('the menu on the home page', () => {
  beforeEach(() => localStorage.clear());

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.useRealTimers();
    localStorage.clear();
  });

  it('is folded with no pin there and keeps the choice, which a screen of an area brings back', async () => {
    localStorage.setItem(SIDEBAR_STORAGE_KEY, 'false');
    const fixture = await render(twoProducts());
    expect(menuFolded(fixture)).toBe(true);
    expect(pin(fixture)).toBeNull();
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('false');

    await visit(fixture, '/f/dns.zone.list');
    expect(menuFolded(fixture)).toBe(false);
    expect(pin(fixture)).not.toBeNull();
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('false');
  });

  it('a pin taken out on a screen of an area is written and outlives the layout', async () => {
    const before = await render(twoProducts());
    await visit(before, '/f/dns.zone.list');
    pin(before)?.click();
    await settle(before);
    expect(menuFolded(before)).toBe(true);
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('true');
    TestBed.resetTestingModule();

    const fixture = await render(twoProducts());
    await visit(fixture, '/f/dns.zone.list');
    expect(menuFolded(fixture)).toBe(true);
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('true');
  });

  it('a menu slid out there is folded again after a screen of an area and back', async () => {
    const fixture = await render(twoProductsWithHome());
    one(fixture, '.side')?.dispatchEvent(new MouseEvent('mouseenter'));
    await settle(fixture);
    expect(menuFolded(fixture)).toBe(false);

    await visit(fixture, '/f/dns.zone.list');
    await visit(fixture, '/');
    expect(TestBed.inject(Router).url).toBe('/');
    expect(menuFolded(fixture)).toBe(true);
  });

  it('drops a focus the mouse left in the menu, so arriving there folds it', async () => {
    const fixture = await render(twoProductsWithHome());
    await visit(fixture, '/f/dns.zone.list');
    const item = one(fixture, 'phx-sidebar-item[data-func="dns.zone.list"] a') as HTMLElement;
    const matches = item.matches.bind(item);
    jest
      .spyOn(item, 'matches')
      .mockImplementation((selector: string) => selector !== ':focus-visible' && matches(selector));
    item.focus();
    expect(document.activeElement).toBe(item);

    await visit(fixture, '/');
    expect(TestBed.inject(Router).url).toBe('/');
    expect(document.activeElement).not.toBe(item);
    expect(menuFolded(fixture)).toBe(true);
  });

  it('keeps a focus from the keyboard, and the menu stays out for it', async () => {
    const fixture = await render(twoProductsWithHome());
    await visit(fixture, '/f/dns.zone.list');
    const item = one(fixture, 'phx-sidebar-item[data-func="dns.zone.list"] a') as HTMLElement;
    item.focus();

    await visit(fixture, '/');
    expect(TestBed.inject(Router).url).toBe('/');
    expect(document.activeElement).toBe(item);
    expect(menuFolded(fixture)).toBe(false);
  });

  it('slides out as the pointer reaches an area of the strip, not the sign', async () => {
    const fixture = await render(twoProducts());
    const enter = async (selector: string): Promise<void> => {
      const target = one(fixture, selector) as HTMLElement;
      target.dispatchEvent(new MouseEvent('mouseenter'));
      await settle(fixture);
    };
    await enter('keel-areas a[data-home]');
    expect(menuFolded(fixture)).toBe(true);
    await enter('keel-areas a[data-area="dns"]');
    expect(menuFolded(fixture)).toBe(false);
  });

  const point = async (
    fixture: ComponentFixture<unknown>,
    selector: string,
    type = 'mouseenter',
  ): Promise<void> => {
    one(fixture, selector)?.dispatchEvent(new MouseEvent(type));
    await settle(fixture);
  };

  const rest = async (fixture: ComponentFixture<unknown>, ms: number): Promise<void> => {
    await jest.advanceTimersByTimeAsync(ms);
    await settle(fixture);
  };

  const shownArea = (fixture: ComponentFixture<unknown>): string | null | undefined =>
    one(fixture, 'phx-sidebar')?.getAttribute('data-menu');

  async function pointedHome(): Promise<ComponentFixture<KeelLayoutComponent>> {
    const fixture = await render(twoProductsWithHome());
    jest.useFakeTimers({ doNotFake: ['requestAnimationFrame', 'cancelAnimationFrame'] });
    await point(fixture, '.side');
    await point(fixture, 'keel-areas a[data-area="hosting"]');
    return fixture;
  }

  it('shows the area under the pointer at once, with no move and no mark', async () => {
    const fixture = await pointedHome();
    expect(shownArea(fixture)).toBe('hosting');
    expect(menuFolded(fixture)).toBe(false);
    expect(TestBed.inject(Router).url).toBe('/');
    expect(one(fixture, 'keel-areas nav a[aria-current]')).toBeNull();
  });

  it('changes the area of an open menu only after the pointer has rested on another', async () => {
    const fixture = await pointedHome();
    await point(fixture, 'keel-areas a[data-area="dns"]');
    await rest(fixture, AREA_REST_MS - 1);
    expect(shownArea(fixture)).toBe('hosting');
    await rest(fixture, 1);
    expect(shownArea(fixture)).toBe('dns');
  });

  it('keeps the area when the pointer leaves the strip for the menu before the rest is over', async () => {
    const fixture = await pointedHome();
    await point(fixture, 'keel-areas a[data-area="dns"]');
    await point(fixture, 'keel-areas nav', 'mouseleave');
    await rest(fixture, AREA_REST_MS);
    expect(shownArea(fixture)).toBe('hosting');
  });

  it('changes no area under the pointer away from the home page', async () => {
    const fixture = await render(twoProductsWithHome());
    await visit(fixture, '/f/dns.zone.list');
    jest.useFakeTimers({ doNotFake: ['requestAnimationFrame', 'cancelAnimationFrame'] });
    await point(fixture, 'keel-areas a[data-area="hosting"]');
    await rest(fixture, AREA_REST_MS);
    expect(shownArea(fixture)).toBe('dns');
  });

  it('is left as it is with one area, which has no strip', async () => {
    const fixture = await render(oneProduct());
    expect(one(fixture, 'keel-areas')).toBeNull();
    expect(menuFolded(fixture)).toBe(false);
    expect(pin(fixture)).not.toBeNull();
  });
});
