import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Messages } from '@globalart/keel/meta';
import { KeelRailComponent, KeelWorkspace, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxLayoutState, PhxPaletteTriggerComponent, PhxTabsService } from '@globalart/phoenix-ui';

const BOOT = resolve(__dirname, '../../../../../../contracts/fixtures/boot.json');
const ZONES = '/f/dns.zone.list';
const REPORT = '/f/dns.report.zones';
const SITES = '/f/hosting.site.list';
const CREATE = '/f/dns.zone.create';
const USERS = '/f/keel.principal.list';

const EN: Messages = {
  menu: { dns: 'DNS', hosting: 'Hosting', access: 'Access', system: 'System' },
  dns: {
    zone: { list: { title: 'Zones' }, shortcut: { create: 'New zone' } },
    report: { zones: { title: 'Zone report' } },
  },
  hosting: { site: { list: { title: 'Sites' } } },
  keel: {
    shell: {
      home: { title: 'Home' },
      find: {
        open: 'Search',
        placeholder: 'Tab, section or action',
        tabs: 'Open tabs',
        closed: 'Recently closed',
        sections: 'Sections',
        actions: 'Actions',
        go: 'Go to the tab',
        field: 'Go to…',
      },
    },
  },
};

type Fixture = ComponentFixture<unknown>;

let harness: RouterTestingHarness;

function boot(): Boot {
  const fixture = JSON.parse(readFileSync(BOOT, 'utf8')) as Boot;
  const [dns, ...rest] = fixture.menu;
  if (dns === undefined) {
    throw new Error('the boot fixture has no menu');
  }
  const report = {
    path: 'dns/report',
    func: 'dns.report.zones',
    label: 'dns.report.zones.title',
    icon: 'chart-line',
  };
  return {
    ...fixture,
    menu: [{ ...dns, items: [...dns.items, report] }, ...rest],
    shortcuts: [{ screen: 'dns.zone.create', label: 'dns.zone.shortcut.create', icon: 'plus' }],
  };
}

async function settle(fixture: Fixture): Promise<void> {
  fixture.detectChanges();
  await new Promise<void>((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

async function go(fixture: Fixture, to: string): Promise<void> {
  await harness.navigateByUrl(to);
  await settle(fixture);
}

async function start(...screens: string[]): Promise<Fixture> {
  const client = new KeelMockClient({ boot: boot(), catalogue: { lang: 'en', messages: EN } });
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  harness = await RouterTestingHarness.create();
  const fixture = harness.fixture;
  for (const screen of ['/', ...screens]) {
    await go(fixture, screen);
  }
  return fixture;
}

function palette(): HTMLElement | null {
  return document.body.querySelector<HTMLElement>('phx-modal');
}

async function shortcut(fixture: Fixture, from: Element = document.body): Promise<void> {
  from.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
  await settle(fixture);
}

function field(): HTMLInputElement {
  const found = palette()?.querySelector('input');
  if (!found) {
    throw new Error('the search window is not open');
  }
  return found;
}

async function type(fixture: Fixture, query: string): Promise<void> {
  const input = field();
  input.value = query;
  input.dispatchEvent(new Event('input'));
  await settle(fixture);
}

async function enter(fixture: Fixture, ctrlKey = false): Promise<void> {
  field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey, bubbles: true }));
  await settle(fixture);
}

function headings(): string[] {
  const groups = [...(palette()?.querySelectorAll('[role="group"]') ?? [])];
  return groups.map(
    (group) =>
      document.getElementById(group.getAttribute('aria-labelledby') ?? '')?.textContent?.trim() ??
      '',
  );
}

function found(): string[] {
  const options = [...(palette()?.querySelectorAll('[role="option"] .option__label') ?? [])];
  return options.map((option) => option.textContent?.trim() ?? '');
}

function magnifier(fixture: Fixture): HTMLElement | null {
  const root = fixture.nativeElement as HTMLElement;
  return root.querySelector<HTMLElement>('phx-rail-item[data-rail="find"] button');
}

function tabCount(): number {
  return TestBed.inject(PhxTabsService).tabs().length;
}

function url(): string {
  return TestBed.inject(Router).url;
}

describe('the search over the whole panel', () => {
  beforeEach(() => {
    localStorage.clear();
    let clock = 0;
    jest.spyOn(Date, 'now').mockImplementation(() => ++clock);
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it('opens and closes on Ctrl+K and leaves the keys of a terminal alone', async () => {
    const fixture = await start(ZONES);
    await shortcut(fixture);
    expect(palette()).not.toBeNull();
    await shortcut(fixture, field());
    expect(palette()).toBeNull();

    const terminal = document.createElement('div');
    terminal.className = 'xterm';
    document.body.append(terminal);
    await shortcut(fixture, terminal);
    expect(palette()).toBeNull();
    terminal.remove();
  });

  it('opens from the field of the tab strip, which stands on the home page too', async () => {
    const fixture = await start();
    const trigger = fixture.debugElement.query(By.directive(PhxPaletteTriggerComponent));
    const button = trigger.nativeElement as HTMLElement;
    expect(button.closest('phx-tab-bar')).not.toBeNull();
    expect(trigger.componentInstance.label()).toBe('Go to…');
    button.click();
    await settle(fixture);
    expect(palette()).not.toBeNull();
  });

  it('keeps the magnifier of the rail for a phone alone', async () => {
    const fixture = await start(ZONES);
    expect(magnifier(fixture)).toBeNull();

    const rail = fixture.debugElement.query(By.directive(KeelRailComponent));
    rail.injector.get(PhxLayoutState).mobile.set(true);
    await settle(fixture);
    const button = magnifier(fixture);
    expect(button?.getAttribute('aria-label')).toBe('Search (Ctrl+K)');
    button?.click();
    await settle(fixture);
    expect(palette()).not.toBeNull();
  });

  it('has no search field in the menu', async () => {
    const fixture = await start(ZONES);
    const menu = (fixture.nativeElement as HTMLElement).querySelector('phx-sidebar');
    expect(menu?.querySelector('keel-menu-head')).not.toBeNull();
    expect(menu?.querySelectorAll('input, phx-sidebar-search')).toHaveLength(0);
  });

  it('offers the other tabs, the latest first, and the actions before a word is typed', async () => {
    const fixture = await start(ZONES, SITES, USERS);
    await shortcut(fixture);
    expect(headings()).toEqual(['Open tabs', 'Actions']);
    expect(found()).toEqual(['Sites', 'Zones', 'Home', 'New zone']);
  });

  it('finds tabs, sections of every product and actions, in that order', async () => {
    const fixture = await start(ZONES, USERS);
    await shortcut(fixture);
    await type(fixture, 'zo');
    expect(headings()).toEqual(['Open tabs', 'Sections', 'Actions']);
    expect(found()).toEqual(['Zones', 'Zones', 'Zone report', 'New zone']);
  });

  it('goes to a found tab without another one', async () => {
    const fixture = await start(SITES, ZONES);
    const opened = tabCount();
    await shortcut(fixture);
    await enter(fixture);
    expect(url()).toBe(SITES);
    expect(tabCount()).toBe(opened);
    expect(palette()).toBeNull();
  });

  it('opens a section in the current tab, and in a new one with Ctrl', async () => {
    const fixture = await start(ZONES);
    await shortcut(fixture);
    const opened = tabCount();
    await type(fixture, 'report');
    await enter(fixture);
    expect(url()).toBe(REPORT);
    expect(tabCount()).toBe(opened);

    await shortcut(fixture);
    await type(fixture, 'zones');
    await enter(fixture, true);
    expect(url().split('?')[0]).toBe(ZONES);
    expect(tabCount()).toBe(opened + 1);
  });

  it('finds a closed tab and brings it back', async () => {
    const fixture = await start(SITES, ZONES);
    const opened = tabCount();
    const sites = TestBed.inject(PhxTabsService)
      .tabs()
      .find((tab) => tab.label === 'Sites');
    if (!sites) {
      throw new Error('the Sites tab is not open');
    }
    TestBed.inject(KeelWorkspace).close(sites);
    await settle(fixture);
    expect(tabCount()).toBe(opened - 1);

    await shortcut(fixture);
    expect(headings()).toEqual(['Open tabs', 'Recently closed', 'Actions']);
    await type(fixture, 'sit');
    expect(headings()).toEqual(['Recently closed', 'Sections']);
    await enter(fixture);
    expect(url()).toBe(SITES);
    expect(tabCount()).toBe(opened);
    expect(palette()).toBeNull();
  });

  it('runs an action like its tile on the home screen', async () => {
    const fixture = await start(SITES);
    await shortcut(fixture);
    await type(fixture, 'new');
    await enter(fixture);
    expect(url()).toBe(CREATE);
  });
});
