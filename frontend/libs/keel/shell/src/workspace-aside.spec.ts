import { BreakpointObserver } from '@angular/cdk/layout';
import { Location } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Component, DestroyRef, getDebugNode, inject } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideNoopAnimations } from '@angular/platform-browser/animations';
import { RouteReuseStrategy, Router, provideRouter, type Routes } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import type {
  Boot,
  BootMenuGroup,
  BootPrincipal,
  Descriptor,
  Envelope,
} from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelAside,
  KeelNavigation,
  injectKeelViewContext,
  provideKeelViews,
  type KeelAsideRows,
  type KeelUnsaved,
  type ScreenTarget,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { of } from 'rxjs';
import { PhxConfirmService, PhxTabsService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { keelRouterFeatures, screenRoutes } from './routes';
import { KeelLayoutComponent } from './layout/layout.component';
import { KeelProductChoices } from './layout/product-choices';
import { KeelProductMenu } from './layout/product-menu.service';
import { KeelRouteReuse } from './workspace/reuse';
import { KeelWorkspace } from './workspace/workspace';

const CONTRACTS = resolve(__dirname, '../../../../../contracts');
const ZONES = '/f/dns.zone.list';
const PLAIN = '/f/demo.plain.get';
const ONE = '01J8A0000000000000000000Z1';
const TWO = '01J8A0000000000000000000Z2';
const THREE = '01J8A0000000000000000000Z3';
const PAUSE_PASSED_MS = 320;
const SUPPORT: BootPrincipal['actor'] = {
  id: '01J8A0000000000000000000B9',
  login: 'support',
  level: 'admin',
  via: 'su',
};

const MENU: BootMenuGroup[] = [
  {
    id: 'demo',
    label: 'demo.group',
    icon: 'globe',
    items: [
      { path: 'zones', label: 'demo.zones', func: 'dns.zone.list' },
      { path: 'other', label: 'demo.other', func: 'demo.other.get' },
    ],
  },
];

const NARROWED: BootMenuGroup[] = [
  {
    id: 'demo',
    label: 'demo.group',
    icon: 'globe',
    items: [
      {
        path: 'zones',
        label: 'demo.zones',
        func: 'dns.zone.list',
        own_menu: true,
        switcher: {
          label: 'demo.cluster',
          func: 'demo.cluster.options',
          param: 'cluster',
          narrow: { label: 'demo.spaces', func: 'demo.space.options', param: 'namespaces' },
        },
        children: [
          {
            path: 'zones/list',
            label: 'demo.zones',
            func: 'dns.zone.list',
            scoped: true,
            narrowed: true,
          },
        ],
      },
    ],
  },
];

const TABBED: BootMenuGroup[] = [
  {
    id: 'demo',
    label: 'demo.group',
    icon: 'globe',
    items: [
      {
        path: 'zones',
        label: 'demo.zones',
        func: 'dns.zone.list',
        children: [
          { path: 'zones/list', label: 'demo.zones', func: 'dns.zone.list' },
          { path: 'zones/stats', label: 'demo.stats', func: 'demo.zone.stats' },
        ],
      },
      {
        path: 'other',
        label: 'demo.other',
        func: 'demo.other.get',
        children: [
          { path: 'other/one', label: 'demo.other', func: 'demo.other.get' },
          { path: 'other/plain', label: 'demo.plain', func: 'demo.plain.get' },
        ],
      },
    ],
  },
];

const ROUTES: Routes = [
  { path: '', pathMatch: 'full', children: [] },
  { path: 'f', children: screenRoutes([]) },
];

const IN_LAYOUT: Routes = [{ path: '', component: KeelLayoutComponent, children: ROUTES }];

const made: ObjectComponent[] = [];

@Component({
  selector: 'keel-test-object',
  template: '<p class="shown">{{ id }}</p><input (input)="type($event)" />',
})
class ObjectComponent implements KeelUnsaved {
  readonly navigation = inject(KeelNavigation);
  readonly aside = inject(KeelAside, { optional: true });
  readonly id = String(injectKeelViewContext().params['id']);
  destroyed = false;
  private text = '';

  constructor() {
    made.push(this);
    inject(DestroyRef).onDestroy(() => (this.destroyed = true));
  }

  type(event: Event): void {
    this.text = (event.target as HTMLInputElement).value;
  }

  unsaved(): boolean {
    return this.text !== '';
  }
}

function read<T>(path: string): T {
  return JSON.parse(readFileSync(`${CONTRACTS}/${path}`, 'utf8')) as T;
}

function answered(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-aside' } };
}

function zones(rows: [string, string][], total = rows.length): Envelope {
  return answered({
    data: rows.map(([id, name]) => ({ id, name, state: 'active', serial: 1 })),
    total,
    totals: null,
  });
}

let harness: RouterTestingHarness;
let client: KeelMockClient;

function configure(
  params: Record<string, string>,
  menu = MENU,
  routes = ROUTES,
  actor: BootPrincipal['actor'] = null,
): void {
  const funcs = ['demo.object.get', 'demo.plain.get', 'demo.other.get'];
  const list = read<Descriptor>('dump/user/functions/dns.zone.list.json');
  const detail = { screen: 'demo.object.get', params };
  const boot = read<Boot>('fixtures/boot.json');
  client = new KeelMockClient({
    boot: {
      ...boot,
      principal: boot.principal ? { ...boot.principal, actor } : null,
      menu,
      views: funcs,
    },
    descriptors: [{ ...list, ui: { ...list.ui, detail } } as Descriptor],
    catalogue: {
      lang: 'en',
      messages: {
        keel: {
          aside: { opened: 'Opened: {name}' },
          shell: { unsaved: { text: 'one', text_many: '{count}' } },
        },
      },
    },
    answers: {
      'demo.cluster.options': answered({ data: [{ value: 'c1', label: 'one' }], more: false }),
      'dns.zone.list': zones([
        [ONE, 'one.example'],
        [TWO, 'two.example'],
      ]),
    },
  });
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter(routes, ...keelRouterFeatures()),
      { provide: RouteReuseStrategy, useClass: KeelRouteReuse },
      provideKeelViews(
        [...funcs, 'demo.hidden.get'].map((func) => ({
          func,
          component: ObjectComponent,
          aside: func === 'demo.object.get' || func === 'demo.hidden.get',
        })),
      ),
      { provide: KeelClient, useValue: client },
      { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
      KeelProductChoices,
      KeelProductMenu,
    ],
  });
}

async function load(): Promise<void> {
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  TestBed.inject(KeelWorkspace);
  harness = await RouterTestingHarness.create();
}

async function start(params: Record<string, string> = { id: '$id' }, menu = MENU): Promise<void> {
  configure(params, menu);
  await load();
  TestBed.inject(Router).setUpLocationChangeListener();
}

async function settle(): Promise<void> {
  for (let round = 0; round < 5; round++) {
    TestBed.flushEffects();
    harness.fixture.detectChanges();
    await new Promise<void>((done) => setTimeout(done, 0));
  }
  harness.fixture.detectChanges();
}

async function paused(): Promise<void> {
  await new Promise<void>((done) => setTimeout(done, PAUSE_PASSED_MS));
  await settle();
}

interface Entry {
  path: string;
  state: unknown;
}

function historyEntry(): Entry {
  const location = TestBed.inject(Location);
  return { path: location.path(true), state: location.getState() };
}

async function reload(history: Entry[]): Promise<void> {
  TestBed.resetTestingModule();
  configure({ id: '$id' });
  const location = TestBed.inject(Location);
  history.forEach(({ path, state }, at) => {
    if (at === 0) {
      location.replaceState(path, '', state);
    } else {
      location.go(path, '', state);
    }
  });
  await load();
  TestBed.inject(Router).initialNavigation();
  await settle();
}

async function go(url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle();
}

async function back(): Promise<void> {
  TestBed.inject(Location).back();
  await settle();
}

function find<T extends HTMLElement>(selector: string): T | null {
  return (harness.fixture.nativeElement as HTMLElement).querySelector<T>(selector);
}

function element<T extends HTMLElement>(selector: string): T {
  const found = find<T>(selector);
  if (found === null) {
    throw new Error(`nothing at ${selector}`);
  }
  return found;
}

function url(): string {
  return TestBed.inject(Router).url;
}

function shown(): string | null {
  return find('.shown')?.textContent ?? null;
}

function current(): ObjectComponent {
  const last = made[made.length - 1];
  if (last === undefined) {
    throw new Error('no object was made');
  }
  return last;
}

function seam(): KeelAside {
  const node = getDebugNode(element('keel-list'));
  if (node === null) {
    throw new Error('the list has no debug node');
  }
  return node.injector.get(KeelAside);
}

function object(id: string, screen = 'demo.object.get'): ScreenTarget {
  return { screen, params: { id } };
}

async function open(row: string, target = object(row)): Promise<boolean> {
  const answer = await seam().open(row, target);
  await settle();
  return answer;
}

function stubRows(
  beside: KeelAsideRows['beside'] = (row, step) =>
    Promise.resolve([ONE, TWO][[ONE, TWO].indexOf(row) + step] ?? null),
  target: KeelAsideRows['target'] = (row) => object(row),
): KeelAsideRows {
  return { beside, target, has: () => true, focus: () => undefined };
}

async function attach(rows: KeelAsideRows): Promise<void> {
  seam().attach(rows);
  await settle();
}

function listRows(): HTMLElement[] {
  const root = harness.fixture.nativeElement as HTMLElement;
  return [...root.querySelectorAll<HTMLElement>('.under .body .row')];
}

async function press(selector: string): Promise<void> {
  element(selector).click();
  await settle();
}

async function type(text: string): Promise<void> {
  const input = element<HTMLInputElement>('.layer input');
  input.value = text;
  input.dispatchEvent(new Event('input'));
  await settle();
}

async function answer(leave: boolean): Promise<void> {
  const [question, ...others] = TestBed.inject(PhxConfirmService).confirms();
  if (question === undefined || others.length > 0) {
    throw new Error('not exactly one question');
  }
  if (leave) {
    question.confirm();
  } else {
    question.cancel();
  }
  await settle();
}

function questions(): number {
  return TestBed.inject(PhxConfirmService).confirms().length;
}

function lay(width: number, left = 0): void {
  const area = harness.fixture.nativeElement as HTMLElement;
  area.style.overflowY = 'auto';
  area.getBoundingClientRect = () => ({ top: 0, left, width, height: 800 }) as DOMRect;
}

function widthOfPanel(): string {
  return element('.layer > .panel').style.width;
}

function storedWidth(): string | null {
  const person = TestBed.inject(KeelBoot).principal()?.id;
  return localStorage.getItem(`keel.aside.v1.${person}`);
}

async function mouse(type: string, clientX: number): Promise<void> {
  element('keel-aside-edge').dispatchEvent(
    new MouseEvent(type, { button: 0, clientX, bubbles: true }),
  );
  await settle();
}

async function key(selector: string, name: string): Promise<void> {
  element(selector).dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true }));
  await settle();
}

function describing(answers: Record<string, () => Promise<Descriptor>>): void {
  const descriptors = TestBed.inject(KeelDescriptors);
  const get = descriptors.get.bind(descriptors);
  jest
    .spyOn(descriptors, 'get')
    .mockImplementation((func) => (func in answers ? answers[func]() : get(func)));
}

function threeRows(): KeelAsideRows {
  const ids = [ONE, TWO, THREE];
  return stubRows((row, step) => Promise.resolve(ids[ids.indexOf(row) + step] ?? null));
}

function tabIds(): string[] {
  return TestBed.inject(PhxTabsService)
    .tabs()
    .map((tab) => tab.id);
}

async function chooseInMenu(): Promise<void> {
  void TestBed.inject(KeelWorkspace).openFunc({
    func: 'dns.zone.list',
    url: ZONES,
    label: 'demo.zones',
    icon: null,
    problem: null,
    tabs: [],
  });
  await settle();
}

describe('a panel beside a list', () => {
  beforeEach(() => {
    localStorage.clear();
    made.length = 0;
  });

  afterEach(() => {
    TestBed.inject(PhxConfirmService).closeAll();
    TestBed.resetTestingModule();
    localStorage.clear();
  });

  it('opens a row, steps inside and closes after two Backs, asking the list once', async () => {
    await start();
    await go(ZONES);
    const tabs = tabIds();

    await expect(open(ONE)).resolves.toBe(true);
    expect(url()).toBe(`${ZONES}?selected=${ONE}`);
    expect(shown()).toBe(ONE);
    expect(element('.under').hasAttribute('inert')).toBe(true);

    await current().navigation.screen(object('child'));
    await settle();
    expect(url()).toContain('_at=');
    expect(shown()).toBe('child');
    expect(element<HTMLButtonElement>('.next').disabled).toBe(true);
    expect(tabIds()).toEqual(tabs);

    await back();
    expect(url()).toBe(`${ZONES}?selected=${ONE}`);
    expect(shown()).toBe(ONE);
    await back();
    expect(url()).toBe(ZONES);
    expect(find('.layer')).toBeNull();
    expect(client.callsOf('dns.zone.list')).toHaveLength(1);
  });

  it('keeps the path and the width over a tab of the object and a reload', async () => {
    await start();
    await go(ZONES);
    const list = historyEntry();
    await open(ONE);
    const first = historyEntry();
    await current().navigation.screen(object('child'));
    await settle();
    await press('.width');

    await TestBed.inject(Router).navigateByUrl(`${url()}#yaml`, { replaceUrl: true });
    await settle();
    await reload([list, first, historyEntry()]);

    expect(shown()).toBe('child');
    expect(element('.layer').classList).toContain('wide');
    expect(element('.crumbs').textContent).toContain('›');
    await press('.back');
    expect(shown()).toBe(ONE);
    await press('.close');
    expect(url()).toBe(ZONES);
  });

  it('replaces the address when the cross closes a panel opened by link', async () => {
    await start();
    await go('/f/demo.other.get?id=before');
    await go(`${ZONES}?selected=${ONE}`);
    expect(shown()).toBe(ONE);

    await press('.close');
    expect(url()).toBe(ZONES);
    await back();
    expect(url()).toBe('/f/demo.other.get?id=before');
  });

  it('closes on the veil and on Escape', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await press('.veil');
    expect(url()).toBe(ZONES);

    await open(ONE);
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await settle();
    expect(url()).toBe(ZONES);
  });

  it('keeps the focus on the arrow through the question about a draft', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(stubRows());
    await type('draft');
    const next = element<HTMLButtonElement>('.next');
    next.focus();

    await press('.next');
    expect(next.disabled).toBe(false);
    expect(next.getAttribute('aria-disabled')).toBe('true');
    await press('.next');
    expect(questions()).toBe(1);
    await answer(false);

    expect(document.activeElement).toBe(next);
    expect(next.hasAttribute('aria-disabled')).toBe(false);
  });

  it('leaves the focus in the field when the veil is pressed and the person stays', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await type('draft');
    const input = element<HTMLInputElement>('.layer input');
    input.focus();
    const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });

    element('.veil').dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    await press('.veil');
    await answer(false);

    expect(document.activeElement).toBe(input);
  });

  it('puts everything around it in the layout out of reach and gives it back', async () => {
    configure({ id: '$id' }, TABBED, IN_LAYOUT, SUPPORT);
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideNoopAnimations()] });
    await load();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go(ZONES);
    const around = ['phx-sidebar', 'phx-tab-bar', 'keel-rail', 'phx-banner', 'keel-product-shown'];
    const outOfReach = (): string[] =>
      around.filter((selector) => element(selector).closest('[inert]') !== null);
    const covered = (): boolean => element('phx-layout').classList.contains('covered');
    expect(outOfReach()).toEqual([]);
    expect(covered()).toBe(false);

    await open(ONE);
    expect(outOfReach()).toEqual(around);
    expect(covered()).toBe(true);
    expect(element('.layer > .panel').getAttribute('role')).toBe('dialog');
    expect(element('.layer > .panel').getAttribute('aria-modal')).toBe('true');

    await press('.layer .close');
    expect(find('.layer')).toBeNull();
    expect(outOfReach()).toEqual([]);
    expect(covered()).toBe(false);

    await open(ONE);
    await type('draft');
    await go('/f/demo.other.get?id=else');
    expect(shown()).toBe('else');
    expect(outOfReach()).toEqual([]);
    expect(covered()).toBe(false);

    const list = TestBed.inject(PhxTabsService)
      .tabs()
      .find((tab) => tab.id === '/zones');
    if (list === undefined) {
      throw new Error('the list has no tab');
    }
    void TestBed.inject(KeelWorkspace).activate(list);
    await settle();
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');
    expect(outOfReach()).toEqual(around);
    expect(covered()).toBe(true);
  });

  it('lets a closed panel move away while the list and the menu already work', async () => {
    configure({ id: '$id' }, TABBED, IN_LAYOUT);
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideNoopAnimations()] });
    await load();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go(ZONES);
    const given: string[] = [];
    await attach({ ...stubRows(), focus: (row) => given.push(row) });
    await open(ONE);
    await type('draft');
    const covered = (): boolean => element('phx-layout').classList.contains('covered');
    let finish = (): void => undefined;
    const finished = new Promise<void>((done) => (finish = () => done()));
    Object.defineProperty(Element.prototype, 'getAnimations', {
      configurable: true,
      value: () => [{ finished }],
    });
    try {
      element<HTMLButtonElement>('.layer .close').focus();
      await press('.layer .close');
      await answer(true);

      expect(element('.layer').classList).toContain('leaving');
      expect(given).toEqual([ONE]);
      expect(element('phx-sidebar').closest('[inert]')).toBeNull();
      expect(covered()).toBe(true);
      const unload = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(unload);
      expect(unload.defaultPrevented).toBe(false);
      expect(questions()).toBe(0);

      finish();
      await settle();
      expect(find('.layer')).toBeNull();
      expect(covered()).toBe(false);
    } finally {
      Reflect.deleteProperty(Element.prototype, 'getAnimations');
    }
  });

  it('puts the top bar of a phone out of reach too', async () => {
    configure({ id: '$id' }, MENU, IN_LAYOUT);
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideNoopAnimations(),
        {
          provide: BreakpointObserver,
          useValue: {
            observe: () => of({ matches: true, breakpoints: { '(max-width: 640px)': true } }),
          },
        },
      ],
    });
    await load();
    TestBed.inject(Router).setUpLocationChangeListener();
    await go(ZONES);
    expect(element('phx-topbar').hasAttribute('inert')).toBe(false);

    await open(ONE);
    expect(element('phx-topbar').hasAttribute('inert')).toBe(true);

    await press('.layer .close');
    expect(element('phx-topbar').hasAttribute('inert')).toBe(false);
  });

  it('keeps row and text on Stay after another row, Back and the menu', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(stubRows());
    await type('draft');

    await press('.next');
    await answer(false);
    await back();
    await answer(false);
    await chooseInMenu();
    await answer(false);

    expect(url()).toBe(`${ZONES}?selected=${ONE}`);
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');
    expect(made).toHaveLength(1);
    const unload = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);

    await chooseInMenu();
    await answer(true);
    expect(url()).toBe(ZONES);
    expect(find('.layer')).toBeNull();
    expect(questions()).toBe(0);
  });

  it('asks once when a draft on a step of a panel opened by link is left', async () => {
    await start();
    const leaving = [
      () => press('.close'),
      () => press('.veil'),
      async () => {
        document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
        await settle();
      },
    ];
    for (const leave of leaving) {
      await go(`${ZONES}?selected=${ONE}`);
      await current().navigation.screen(object('child'));
      await settle();
      await type('draft');

      await leave();
      await answer(true);

      expect(questions()).toBe(0);
      expect(url()).toBe(ZONES);
      expect(find('.layer')).toBeNull();
    }
  });

  it('takes the list back to its page on Stay at its edge', async () => {
    await start();
    const first = zones(
      [
        [ONE, 'one.example'],
        [TWO, 'two.example'],
      ],
      27,
    );
    client.answer('dns.zone.list', [first, zones([[THREE, 'three.example']], 27), first]);
    await go(ZONES);
    listRows()[1].click();
    await settle();
    await type('draft');

    await press('.next');
    expect(listRows()).toHaveLength(1);
    await answer(false);
    await settle();

    expect(url()).toBe(`${ZONES}?selected=${TWO}`);
    expect(listRows().map((row) => row.getAttribute('aria-current'))).toEqual([null, 'true']);
    expect(element<HTMLButtonElement>('.next').disabled).toBe(false);
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');
    expect(client.callsOf('dns.zone.list')).toHaveLength(3);
  });

  it('takes the list back when the walk to another page is cut short', async () => {
    await start();
    await go(ZONES);
    await open(TWO);
    let page = 1;
    let arrive = (): void => undefined;
    await attach({
      ...stubRows(),
      has: () => page === 1,
      beside: (_row, step) => {
        if (step < 0) {
          page = 1;
          return Promise.resolve(TWO);
        }
        return new Promise((done) => {
          arrive = () => {
            page = 2;
            done(THREE);
          };
        });
      },
    });

    await press('.next');
    await press('.close');
    arrive();
    await settle();

    expect(page).toBe(1);
    expect(url()).toBe(ZONES);
  });

  it('keeps the draft in the panel over a visit to another tab', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await current().navigation.screen(object('child'));
    await settle();
    await type('draft');
    const held = current();

    await go('/f/demo.other.get?id=else');
    const list = TestBed.inject(PhxTabsService)
      .tabs()
      .find((tab) => tab.id === ZONES);
    if (list === undefined) {
      throw new Error('the list has no tab');
    }
    void TestBed.inject(KeelWorkspace).activate(list);
    await settle();

    expect(questions()).toBe(0);
    expect(held.destroyed).toBe(false);
    expect(shown()).toBe('child');
    expect(url()).toContain('_at=');
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');
  });

  it('builds one screen for arrows pressed in a row', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(threeRows());

    await press('.next');
    await press('.next');
    await paused();

    expect(shown()).toBe(THREE);
    expect(made).toHaveLength(2);
  });

  it('ignores the navigation and the name of a content that is gone', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(stubRows());
    const gone = current();
    await press('.next');
    await paused();

    await expect(gone.navigation.screen(object('child'))).resolves.toBe(false);
    await expect(gone.navigation.object(object('child'), 'edge-1')).resolves.toBe(false);
    await expect(gone.navigation.replace(object('child'))).resolves.toBe(false);
    gone.navigation.leave();
    gone.aside?.about?.('gone', 'Gone');
    await settle();

    expect(url()).toBe(`${ZONES}?selected=${TWO}`);
    expect(shown()).toBe(TWO);
    expect(element('.layer > .panel').getAttribute('aria-label')).not.toContain('gone');
  });

  it('says what the screen calls itself in the header, the region and the crumb', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    current().aside?.about?.('checkout', 'Service in shop-prod');
    await settle();

    expect(element('.kind').textContent?.trim()).toBe('Service in shop-prod');
    expect(element('.layer > .panel').getAttribute('aria-label')).toBe(
      'checkout, Service in shop-prod',
    );
    expect(element('.said').textContent).toBe('Opened: checkout, Service in shop-prod');

    await current().navigation.screen(object('child'));
    await settle();
    expect(element('.crumbs .crumb').textContent?.trim()).toBe('checkout');
    expect(element('.layer > .panel').getAttribute('aria-label')).not.toContain('checkout');
  });

  it('gives an action a tab and drops a screen the person may not see', async () => {
    await start();
    await go(ZONES);
    describing({
      'demo.zone.restart': () =>
        Promise.resolve({ name: 'demo.zone.restart', kind: 'action' } as Descriptor),
      'demo.zone.secret': () =>
        Promise.reject(new KeelCallError({ code: 'forbidden', key: 'keel.error.forbidden' })),
    });
    const opened = jest.spyOn(TestBed.inject(KeelNavigation), 'screen').mockResolvedValue(true);

    for (const screen of ['demo.zone.restart', 'demo.zone.secret', 'demo.hidden.get']) {
      await go(`${ZONES}?selected=${ONE}&_at=${encodeURIComponent(`${screen}?id=1`)}`);
      expect(url()).toBe(ZONES);

      await open(ONE, object('row', screen));
      expect(opened).toHaveBeenLastCalledWith(object('row', screen));
      expect(find('.layer')).toBeNull();
    }
  });

  it('does nothing for a row once the place is off the screen', async () => {
    await start();
    await go(ZONES);
    let arrive = (): void => undefined;
    describing({
      'demo.zone.restart': () =>
        new Promise((done) => {
          arrive = () => done({ name: 'demo.zone.restart', kind: 'action' } as Descriptor);
        }),
    });

    const opening = seam().open(ONE, object('x', 'demo.zone.restart'));
    await go('/f/demo.other.get?id=else');
    arrive();
    await expect(opening).resolves.toBe(true);
    await settle();

    expect(url()).toBe('/f/demo.other.get?id=else');
  });

  it('carries the tab of the screen into the tab it opens', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await TestBed.inject(Router).navigateByUrl(`${url()}#yaml`, { replaceUrl: true });
    await settle();

    await press('.open-tab');

    expect(url()).toBe(`/f/demo.object.get?id=${ONE}#yaml`);
  });

  it('names after the row the tab of a screen that cannot stand beside', async () => {
    await start();
    await go(ZONES);

    await seam().open(ONE, object('row', 'demo.plain.get'), 'edge-1');
    await settle();

    const labels = TestBed.inject(PhxTabsService)
      .tabs()
      .map((tab) => tab.label);
    expect(labels).toContain('edge-1');
  });

  it('takes the focus into the panel and gives it back to the row', async () => {
    await start();
    await go(ZONES);
    const given: string[] = [];
    await attach({ ...stubRows(), focus: (row) => given.push(row) });
    await open(ONE);
    expect(document.activeElement).toBe(element('.layer > .panel'));

    await press('.next');
    await paused();
    expect(element('.layer > .panel').contains(document.activeElement)).toBe(true);
    expect(given).toEqual([]);

    element<HTMLButtonElement>('.layer .close').focus();
    await press('.layer .close');
    expect(given).toEqual([TWO]);
  });

  it('leaves Escape to a field, a menu and a dialog inside before it closes', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    const escape = async (target: Element, taken = false): Promise<void> => {
      const event = new KeyboardEvent('keydown', {
        key: 'Escape',
        bubbles: true,
        cancelable: true,
      });
      if (taken) {
        event.preventDefault();
      }
      target.dispatchEvent(event);
      await settle();
    };

    await escape(element('.layer input'));
    await escape(element('.layer .close'), true);
    const overlay = document.createElement('div');
    overlay.className = 'cdk-overlay-container';
    overlay.innerHTML = '<div role="dialog" aria-modal="true"></div>';
    document.body.append(overlay);
    await escape(document.body);
    overlay.remove();
    expect(url()).toBe(`${ZONES}?selected=${ONE}`);

    await escape(element('.layer .close'));
    expect(url()).toBe(ZONES);
  });

  it('names the panel by what it shows and says it once it is there', async () => {
    await start();
    await go(ZONES);
    expect(element('.said').textContent).toBe('');
    await open(ONE);
    const kind = element('.layer > .panel').getAttribute('aria-label');
    expect(element('.said').textContent).toBe(`Opened: ${kind}`);

    await current().navigation.object(object('child'), 'edge-1');
    await settle();
    expect(element('.layer > .panel').getAttribute('aria-label')).toBe(`edge-1, ${kind}`);
    expect(element('.said').textContent).toBe(`Opened: edge-1, ${kind}`);

    await press('.close');
    expect(element('.said').textContent).toBe('');
  });

  it('says in the header what is shown until there are steps', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    expect(element('.kind').textContent?.trim()).toBe(
      element('.layer > .panel').getAttribute('aria-label'),
    );

    await current().navigation.screen(object('child'));
    await settle();
    expect(find('.kind')).toBeNull();
    expect(find('.crumbs')).not.toBeNull();
  });

  it('turns to another row after the pause and builds only the last one', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(stubRows());

    await press('.next');
    expect(url()).toBe(`${ZONES}?selected=${TWO}`);
    expect(current().destroyed).toBe(true);
    expect(made).toHaveLength(1);

    await paused();
    expect(shown()).toBe(TWO);
    expect(made).toHaveLength(2);
  });

  it('stays, asks nothing and dims the arrow when there is no row beside', async () => {
    await start();
    await go(ZONES);
    await open(ONE);
    await attach(stubRows(() => Promise.resolve(null)));
    await type('draft');

    await press('.next');

    expect(questions()).toBe(0);
    expect(url()).toBe(`${ZONES}?selected=${ONE}`);
    expect(element<HTMLButtonElement>('.next').disabled).toBe(true);
    expect(element<HTMLButtonElement>('.previous').disabled).toBe(false);
  });

  it('gives a screen that cannot stand beside a tab, from a row and from the panel', async () => {
    await start();
    await go(ZONES);

    await expect(open(ONE, object('row', 'demo.plain.get'))).resolves.toBe(true);
    expect(url()).toBe(`${PLAIN}?id=row`);
    expect(find('.layer')).toBeNull();

    await go(ZONES);
    await open(ONE);
    await type('draft');
    void current().navigation.replace(object('next', 'demo.plain.get'));
    await settle();
    await answer(true);
    expect(url()).toBe(`${PLAIN}?id=next`);
    expect(tabIds()).toContain(`${PLAIN}?id=next`);
    expect(tabIds()).toContain(ZONES);
  });

  it('gives a tab to a row whose step would not fit in the address', async () => {
    await start();
    await go(ZONES);
    const long = 'x'.repeat(2048);

    await expect(open(ONE, object(long))).resolves.toBe(true);
    expect(url()).toBe(`/f/demo.object.get?id=${long}`);
    expect(find('.layer')).toBeNull();
  });

  it('drops an address that names no screen beside, and a row without a target', async () => {
    await start();
    for (const at of ['demo.plain.get?id=1', 'demo.none.get', '..%2F', 'demo.object.get?id=']) {
      await go(`${ZONES}?selected=${ONE}&_at=${encodeURIComponent(at)}`);
      expect(url()).toBe(ZONES);
      expect(find('.layer')).toBeNull();
    }
    await expect(open('', object('x'))).resolves.toBe(true);
    await expect(open(ONE, object(''))).resolves.toBe(true);
    expect(url()).toBe(ZONES);
  });

  it('closes the panel on other namespaces, asking first when there is a draft', async () => {
    await start({ id: '$id' }, NARROWED);
    const menu = TestBed.inject(KeelProductMenu);
    await go(`${ZONES}?cluster=c1`);
    await open(ONE);
    await type('draft');

    menu.narrowTo('shop');
    await settle();
    await answer(false);
    expect(questions()).toBe(0);
    expect(url()).toBe(`${ZONES}?cluster=c1&selected=${ONE}`);
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');

    menu.narrowTo('shop');
    await settle();
    await answer(true);
    expect(questions()).toBe(0);
    expect(url()).toBe(`${ZONES}?cluster=c1&namespaces=shop`);
    expect(find('.layer')).toBeNull();
  });

  it('moves the edge by arrows and mouse, keeps the share and gives the usual width back', async () => {
    await start();
    await go(ZONES);
    lay(1440);
    await open(ONE);
    expect(widthOfPanel()).toBe('763px');
    expect(element('keel-aside-edge').getAttribute('aria-valuenow')).toBe('763');
    expect(element('keel-aside-edge').getAttribute('aria-valuemax')).toBe('1000');

    await key('keel-aside-edge', 'ArrowLeft');
    expect(widthOfPanel()).toBe('795px');
    await key('keel-aside-edge', 'ArrowRight');
    expect(widthOfPanel()).toBe('763px');
    expect(element('keel-aside-edge').getAttribute('aria-valuetext')).toBe('763 px');
    await key('keel-aside-edge', 'Home');
    expect(widthOfPanel()).toBe('480px');
    await key('keel-aside-edge', 'End');
    expect(widthOfPanel()).toBe('1000px');

    await mouse('pointerdown', 700);
    await mouse('pointermove', 2000);
    await mouse('pointerup', 2000);
    expect(widthOfPanel()).toBe('480px');
    expect(JSON.parse(storedWidth() ?? '')).toEqual({ share: 480 / 1440 });

    await press('.close');
    await open(ONE);
    expect(widthOfPanel()).toBe('480px');

    await mouse('dblclick', 700);
    expect(widthOfPanel()).toBe('763px');
    expect(storedWidth()).toBeNull();
  });

  it('takes the whole area on demand with a link back to the list, keeping the content', async () => {
    await start();
    await go(ZONES);
    lay(1440, 264);
    await open(ONE);
    await type('draft');
    expect(find('.to-list')).toBeNull();

    seam().widen?.();
    await settle();
    expect(element('.layer').classList).toContain('wide');
    expect(element('.layer').style.getPropertyValue('--keel-aside-left')).toBe('264px');
    expect(widthOfPanel()).toBe('');
    expect(find('keel-aside-edge')).toBeNull();
    const listName = TestBed.inject(KeelI18n).t('dns.zone.list.title');
    expect(element('.to-list').textContent).toContain(listName);

    await press('.width');
    expect(element('.layer').classList).not.toContain('wide');
    expect(widthOfPanel()).toBe('763px');
    expect(element<HTMLInputElement>('.layer input').value).toBe('draft');
    expect(made).toHaveLength(1);

    await press('.width');
    await press('.to-list');
    await answer(true);
    expect(url()).toBe(ZONES);
  });

  it('follows the width of the area, not of the window, down to the whole of it', async () => {
    const observed = globalThis.ResizeObserver;
    const seen: (() => void)[] = [];
    globalThis.ResizeObserver = class implements ResizeObserver {
      constructor(private readonly changed: ResizeObserverCallback) {}

      observe(target: Element): void {
        if (target === harness.fixture.nativeElement) {
          seen.push(() => this.changed([], this));
        }
      }

      unobserve(): void {
        return;
      }

      disconnect(): void {
        return;
      }
    };
    try {
      await start();
      await go(ZONES);
      lay(900);
      await open(ONE);
      expect(element('.layer').classList).toContain('wide');
      expect(find('.to-list')).not.toBeNull();
      expect(find('.width')).toBeNull();
      expect(find('keel-aside-edge')).toBeNull();

      lay(1440);
      seen.forEach((change) => change());
      await settle();
      expect(element('.layer').classList).not.toContain('wide');
      expect(find('.to-list')).toBeNull();
      expect(find('keel-aside-edge')).not.toBeNull();
      expect(made).toHaveLength(1);

      for (const lost of ['keel-aside-edge', '.width']) {
        element(lost).focus();
        lay(900);
        seen.forEach((change) => change());
        await settle();
        expect(document.activeElement).toBe(element('.layer > .panel'));
        lay(1440);
        seen.forEach((change) => change());
        await settle();
      }
    } finally {
      globalThis.ResizeObserver = observed;
    }
  });

  it('opens the old address of the object as a page', async () => {
    await start();
    await go('/f/demo.object.get?id=page');

    expect(shown()).toBe('page');
    expect(find('.layer')).toBeNull();
  });

  it('keeps the target in the address when the row carries it in a field', async () => {
    const params = { id: '$target' };
    await start(params);
    await go(`${ZONES}?selected=${ONE}&_at=${encodeURIComponent('demo.object.get?id=linked')}`);
    expect(shown()).toBe('linked');

    await attach(stubRows(undefined, (row) => object(`of-${row}`)));
    await press('.next');
    await paused();
    expect(url()).toContain('_at=');
    expect(shown()).toBe(`of-${TWO}`);

    await go(ZONES);
    await go(`${ZONES}?selected=${TWO}`);
    expect(shown()).toBe(`of-${TWO}`);
    expect(url()).toContain('_at=');

    await go(ZONES);
    await attach(stubRows(undefined, () => null));
    await go(`${ZONES}?selected=gone`);
    expect(url()).toBe(ZONES);
  });
});
