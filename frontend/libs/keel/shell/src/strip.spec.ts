import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot } from '@globalart/keel/meta';
import { KeelNavigation } from '@globalart/keel/renderer';
import { KeelLayoutComponent, KeelWorkspace, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxTabBarComponent, PhxTabsService, type PhxTab } from '@globalart/phoenix-ui';

const BOOT = resolve(__dirname, '../../../../../contracts/fixtures/boot.json');
const PARENT = '/f/dns.zone.list';
const CHILD = '/f/dns.record.list?zone_id=z1';
const OTHER = '/f/dns.report.zones';
const SEARCH = { search: 'a', sort: null, filters: [], page: 1 };

type Fixture = ComponentFixture<KeelLayoutComponent>;

async function settle(fixture: Fixture): Promise<void> {
  fixture.detectChanges();
  await new Promise<void>((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

function ids(): string[] {
  return TestBed.inject(PhxTabsService)
    .tabs()
    .map((tab) => tab.id);
}

function url(): string {
  return TestBed.inject(Router).url;
}

async function go(fixture: Fixture, to: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(to);
  await settle(fixture);
}

async function open(last: string): Promise<Fixture> {
  const client = new KeelMockClient({
    boot: JSON.parse(readFileSync(BOOT, 'utf8')) as Boot,
    catalogue: { lang: 'en', messages: {} },
  });
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelLayoutComponent);
  await settle(fixture);
  await go(fixture, OTHER);
  await go(fixture, PARENT);
  await TestBed.inject(KeelNavigation).screen({
    screen: 'dns.record.list',
    params: { zone_id: 'z1' },
  });
  await settle(fixture);
  const workspace = TestBed.inject(KeelWorkspace);
  workspace.saveListState(PARENT, 'dns.zone.list', SEARCH);
  workspace.saveListState(CHILD, 'dns.record.list', SEARCH);
  if (last !== CHILD) {
    await go(fixture, last);
  }
  expect(ids()).toEqual([OTHER, PARENT, CHILD]);
  return fixture;
}

function element(fixture: Fixture, selector: string): HTMLElement {
  const found = (fixture.nativeElement as HTMLElement).querySelector<HTMLElement>(selector);
  if (found === null) {
    throw new Error(`no ${selector}`);
  }
  return found;
}

function stripTab(fixture: Fixture, index: number): HTMLElement {
  const found = (fixture.nativeElement as HTMLElement).querySelectorAll<HTMLElement>(
    'phx-tab-bar [role="tab"]',
  )[index];
  if (found === undefined) {
    throw new Error(`no tab ${index}`);
  }
  return found;
}

async function fromMenu(fixture: Fixture, index: number, item: string): Promise<void> {
  stripTab(fixture, index).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true }));
  await settle(fixture);
  const found = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (candidate) => candidate.querySelector('.text')?.textContent?.trim() === item,
  );
  if (found === undefined) {
    throw new Error(`no menu item ${item}`);
  }
  found.click();
}

async function listed(): Promise<Fixture> {
  const fixture = await open(OTHER);
  element(fixture, 'phx-tab-bar .tally').click();
  await settle(fixture);
  return fixture;
}

function everythingGone(): void {
  expect(ids()).toEqual([PARENT]);
  expect(url()).toBe(PARENT);
  expect(TestBed.inject(KeelWorkspace).listState(CHILD, 'dns.record.list')).toBeNull();
}

function parentGone(): void {
  const workspace = TestBed.inject(KeelWorkspace);
  expect(ids()).toEqual([OTHER]);
  expect(url()).toBe(OTHER);
  expect(workspace.listState(PARENT, 'dns.zone.list')).toBeNull();
  expect(workspace.listState(CHILD, 'dns.record.list')).toBeNull();
}

describe('what the strip asks for goes through the rules of the workspace', () => {
  beforeEach(() => localStorage.clear());

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
    localStorage.clear();
  });

  it.each<[string, (tab: HTMLElement) => void]>([
    [
      'the Delete key',
      (tab) => tab.dispatchEvent(new KeyboardEvent('keydown', { key: 'Delete', bubbles: true })),
    ],
    [
      'the middle button',
      (tab) => tab.dispatchEvent(new MouseEvent('auxclick', { button: 1, bubbles: true })),
    ],
  ])('%s on a parent closes its child and leaves the closed screen', async (_way, act) => {
    const fixture = await open(CHILD);
    act(stripTab(fixture, 1));
    await settle(fixture);
    parentGone();
  });

  it('the cross of an active parent closes its child and leaves the closed screen', async () => {
    const fixture = await open(PARENT);
    stripTab(fixture, 1).querySelector<HTMLElement>('.tab__close-button')?.click();
    await settle(fixture);
    parentGone();
  });

  it('Close in the menu of a parent closes its child', async () => {
    const fixture = await open(CHILD);
    await fromMenu(fixture, 1, 'Close');
    await settle(fixture);
    parentGone();
  });

  it('Close others in the menu closes the other blocks whole', async () => {
    const fixture = await open(CHILD);
    await fromMenu(fixture, 0, 'Close others');
    await settle(fixture);
    parentGone();
  });

  it('Close to the right in the menu closes the blocks behind and comes to the tab', async () => {
    const fixture = await open(CHILD);
    await fromMenu(fixture, 0, 'Close to the right');
    await settle(fixture);
    parentGone();
  });

  it('Close all in the menu drops everything and leaves for the home of the menu', async () => {
    const fixture = await open(CHILD);
    await fromMenu(fixture, 0, 'Close all');
    await settle(fixture);
    everythingGone();
  });

  it.each<[string, (bar: PhxTabBarComponent, parent: PhxTab, other: PhxTab) => void]>([
    ['a move', (bar, parent, other) => bar.move.emit({ tab: parent, before: other })],
    ['a pin', (bar, parent) => bar.pin.emit({ tab: parent, pinned: true })],
  ])('%s asked for by the strip takes the block to the front', async (_what, act) => {
    const fixture = await open(CHILD);
    const bar = fixture.debugElement.query(By.directive(PhxTabBarComponent))
      .componentInstance as PhxTabBarComponent;
    const [other, parent] = TestBed.inject(PhxTabsService).tabs();
    act(bar, parent as PhxTab, other as PhxTab);
    await settle(fixture);
    expect(ids()).toEqual([PARENT, CHILD, OTHER]);
  });

  it('gets the tabs of the product of the screen and those of the others under their names', async () => {
    const fixture = await open(CHILD);
    await go(fixture, '/f/keel.principal.list');
    const bar = fixture.debugElement.query(By.directive(PhxTabBarComponent))
      .componentInstance as PhxTabBarComponent;
    expect(bar.tabs()?.map((tab) => tab.id)).toEqual(['/access/users']);
    expect(bar.otherAreas().map((area) => [area.id, area.tabs.map((tab) => tab.id)])).toEqual([
      ['dns', [OTHER, PARENT, CHILD]],
    ]);
    expect([bar.areaLabel(), bar.findLabel(), bar.closeAllLabel()]).toEqual([
      'keel.shell.areas.account',
      'keel.shell.tabs.find_all',
      'keel.shell.tabs.close_all_in',
    ]);
  });

  it('the cross of a listed parent closes its child', async () => {
    const fixture = await listed();
    document.body.querySelectorAll<HTMLElement>('.open-tab__close')[1]?.click();
    await settle(fixture);
    parentGone();
  });

  it('Close all tabs under the list of open tabs drops everything and leaves', async () => {
    const fixture = await listed();
    [...document.body.querySelectorAll<HTMLElement>('phx-dropdown-item.open-tab')].at(-1)?.click();
    await settle(fixture);
    everythingGone();
    expect(TestBed.inject(KeelWorkspace).listState(PARENT, 'dns.zone.list')).toBeNull();
  });
});
