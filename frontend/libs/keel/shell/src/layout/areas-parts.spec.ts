import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Messages } from '@globalart/keel/meta';
import { keelProviders } from '@globalart/keel/shell';
import { KeelMockClient } from '@globalart/keel/testing';
import type { AreaLink, MenuHit } from './area-view';
import { KeelAreasComponent } from './areas.component';
import { KeelMenuHeadComponent } from './menu-head.component';
import { KeelMenuHitsComponent } from './menu-hits.component';
import type { BrandView } from './sidebar';

const WORDS = resolve(__dirname, '../../../../../../crates/kernel/i18n/en.json');
const BRAND: BrandView = { name: 'KeelPanel', logo: null, mark: null, initial: 'K' };

function area(id: string, over: Partial<AreaLink> = {}): AreaLink {
  return {
    id,
    label: id,
    icon: null,
    url: `/f/${id}`,
    badge: null,
    current: false,
    shown: false,
    divided: false,
    ...over,
  };
}

async function words(): Promise<void> {
  const messages = JSON.parse(readFileSync(WORDS, 'utf8')) as Messages;
  const client = new KeelMockClient({ catalogue: { lang: 'en', messages } });
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

async function strip(areas: AreaLink[], home = false): Promise<ComponentFixture<unknown>> {
  const fixture = TestBed.createComponent(KeelAreasComponent);
  fixture.componentRef.setInput('areas', areas);
  fixture.componentRef.setInput('brand', BRAND);
  fixture.componentRef.setInput('home', home);
  await settle(fixture);
  return fixture;
}

async function found(hits: MenuHit[]): Promise<HTMLElement> {
  const fixture = TestBed.createComponent(KeelMenuHitsComponent);
  fixture.componentRef.setInput('hits', hits);
  await settle(fixture);
  return fixture.nativeElement;
}

async function head(): Promise<ComponentFixture<KeelMenuHeadComponent>> {
  const fixture = TestBed.createComponent(KeelMenuHeadComponent);
  fixture.componentRef.setInput('name', 'Hosting');
  fixture.componentRef.setInput('brand', BRAND);
  await settle(fixture);
  return fixture;
}

function one(root: ComponentFixture<unknown>, selector: string): HTMLElement {
  const element = (root.nativeElement as HTMLElement).querySelector<HTMLElement>(selector);
  if (element === null) {
    throw new Error(`no ${selector}`);
  }
  return element;
}

function press(element: HTMLElement, key: string): KeyboardEvent {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
  element.dispatchEvent(event);
  return event;
}

describe('the parts of the menu by areas', () => {
  beforeEach(words);

  it('says which area is open and that the home page is', async () => {
    const fixture = await strip([area('dns', { current: true }), area('monitor')], false);
    expect(one(fixture, 'a[data-area="dns"]').getAttribute('aria-current')).toBe('true');
    expect(one(fixture, 'a[data-area="monitor"]').getAttribute('aria-current')).toBeNull();
    expect(one(fixture, 'a[data-home]').getAttribute('aria-current')).toBeNull();
    fixture.componentRef.setInput('home', true);
    await settle(fixture);
    expect(one(fixture, 'a[data-home]').getAttribute('aria-current')).toBe('page');
  });

  it('marks the area whose menu is shown apart from the area of the screen', async () => {
    const fixture = await strip([area('dns', { shown: true }), area('monitor', { current: true })]);
    expect(one(fixture, 'a[data-area="dns"]').classList).toContain('shown');
    expect(one(fixture, 'a[data-area="dns"]').getAttribute('aria-current')).toBeNull();
    expect(one(fixture, 'a[data-area="monitor"]').classList).not.toContain('shown');
    expect(one(fixture, 'a[data-area="monitor"]').getAttribute('aria-current')).toBe('true');
  });

  it('draws a count above ninety nine as 99+ and says it whole', async () => {
    const fixture = await strip([area('monitor', { badge: 120 })]);
    expect(one(fixture, '.count').textContent).toBe('99+');
    expect(one(fixture, '.count').getAttribute('aria-hidden')).toBe('true');
    expect(one(fixture, '.said').textContent).toBe('Open problems: 120');
  });

  it('goes from the last area to the first with the arrow down', async () => {
    const fixture = await strip([area('dns'), area('monitor')]);
    const last = one(fixture, 'a[data-area="monitor"]');
    last.focus();
    expect(press(last, 'ArrowDown').defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(one(fixture, 'a[data-area="dns"]'));
  });

  it('tells of Enter and of the arrow down in the field of the search', async () => {
    const fixture = await head();
    const told: string[] = [];
    fixture.componentInstance.enter.subscribe(() => told.push('enter'));
    fixture.componentInstance.down.subscribe(() => told.push('down'));
    const field = one(fixture, 'phx-sidebar-search input');
    expect(press(field, 'Enter').defaultPrevented).toBe(true);
    expect(press(field, 'ArrowDown').defaultPrevented).toBe(true);
    expect(press(one(fixture, 'phx-sidebar-search .toggle'), 'Enter').defaultPrevented).toBe(false);
    expect(told).toEqual(['enter', 'down']);
  });

  it('folds the search when its query is emptied from outside', async () => {
    const fixture = await head();
    const search = one(fixture, 'phx-sidebar-search');
    fixture.componentRef.setInput('query', 'users');
    await settle(fixture);
    expect(search.classList).toContain('expanded');
    fixture.componentRef.setInput('query', '');
    await settle(fixture);
    expect(search.classList).not.toContain('expanded');
  });

  it('says that nothing was found', async () => {
    const element = await found([]);
    expect(element.querySelector('[role="status"]')?.textContent).toBe('Nothing found');
    expect(element.querySelector('ul')).toBeNull();
  });

  it('marks what matched inside the name', async () => {
    const element = await found([
      {
        area: 'dns',
        key: 'dns.zone.list',
        func: 'dns.zone.list',
        url: '/f/dns.zone.list',
        icon: 'globe',
        parts: [
          { text: 'Zo', match: true },
          { text: 'nes', match: false },
        ],
        place: 'DNS',
      },
    ]);
    expect(element.querySelector('.name mark')?.textContent).toBe('Zo');
    expect(element.querySelector('.name')?.textContent?.trim()).toBe('Zones');
  });
});
