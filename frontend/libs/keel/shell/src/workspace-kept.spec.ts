import { Location } from '@angular/common';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Component, DestroyRef, inject, NgZone } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { RouteReuseStrategy, Router, provideRouter, type Routes } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuGroup, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  provideKeelViews,
  type KeelUnsaved,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxTabsService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { keelRouterFeatures, screenRoutes } from './routes';
import { KeelRouteReuse } from './workspace/reuse';
import { KeelWorkspace } from './workspace/workspace';

function flush(): void {
  TestBed.inject(NgZone).run(() => TestBed.tick());
}

const CONTRACTS = resolve(__dirname, '../../../../../contracts');
const BOOT = `${CONTRACTS}/fixtures/boot.json`;
const ZONE_EDIT = `${CONTRACTS}/fixtures/descriptor-dns-zone-edit.json`;
const ZONE_LIST = `${CONTRACTS}/dump/user/functions/dns.zone.list.json`;
const ZONES = '/f/dns.zone.list';
const FORM = '/f/dns.zone.edit';
const ZONE = '01J8A0000000000000000000Z1';
const OTHER_ZONE = '01J8A0000000000000000000Z2';
const NAME = 'keel-field[data-field="name"] input';
const ZONE_ROWS = 'keel-master-detail keel-list.master .body .row';
const DRAFT = '/f/demo.draft.edit';
const OTHER = '/f/demo.other.list';
const NOTE = '/f/demo.note.edit';
const NOTES = '/f/demo.note.list';

const MENU: BootMenuGroup[] = [
  {
    id: 'demo',
    label: 'demo.group',
    icon: 'globe',
    items: [
      { path: 'draft', label: 'demo.draft', func: 'demo.draft.edit' },
      { path: 'other', label: 'demo.other', func: 'demo.other.list' },
      {
        path: 'notes',
        label: 'demo.notes',
        func: 'demo.note.list',
        children: [
          { path: 'notes/list', label: 'demo.notes', func: 'demo.note.list' },
          { path: 'notes/edit', label: 'demo.note', func: 'demo.note.edit' },
        ],
      },
    ],
  },
];

const ROUTES: Routes = [
  { path: '', pathMatch: 'full', children: [] },
  { path: 'logout', children: [] },
  { path: 'f', children: screenRoutes([]) },
];

const made: DraftComponent[] = [];
const destroyed: DraftComponent[] = [];

@Component({
  selector: 'keel-test-draft',
  template: '<input (input)="type($event)" />',
})
class DraftComponent implements KeelUnsaved {
  readonly navigation = inject(KeelNavigation);
  private text = '';

  constructor() {
    made.push(this);
    inject(DestroyRef).onDestroy(() => destroyed.push(this));
  }

  type(event: Event): void {
    this.text = (event.target as HTMLInputElement).value;
  }

  unsaved(): boolean {
    return this.text !== '';
  }
}

function read<T>(path: string): T {
  return JSON.parse(readFileSync(path, 'utf8')) as T;
}

function split(): Descriptor {
  const list = read<Descriptor>(ZONE_LIST);
  const detail = { screen: 'dns.zone.edit', params: { parent: '$id' } };
  return { ...list, ui: { ...list.ui, layout: 'master-detail', detail } } as Descriptor;
}

function answered(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kept' } };
}

let harness: RouterTestingHarness;

async function settle(): Promise<void> {
  for (let round = 0; round < 2; round++) {
    flush();
    harness.fixture.detectChanges();
    await new Promise<void>((done) => setTimeout(done, 0));
  }
  harness.fixture.detectChanges();
}

async function go(url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle();
}

function element<T extends HTMLElement>(selector: string, at = 0): T {
  const found = (harness.fixture.nativeElement as HTMLElement).querySelectorAll<T>(selector)[at];
  if (found === undefined) {
    throw new Error(`nothing at ${selector}`);
  }
  return found;
}

function input(selector = 'input'): HTMLInputElement {
  return element<HTMLInputElement>(selector);
}

function type(text: string, selector = 'input'): void {
  input(selector).value = text;
  input(selector).dispatchEvent(new Event('input'));
}

async function press(selector: string, at = 0): Promise<void> {
  element(selector, at).click();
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

function ids(): string[] {
  return TestBed.inject(PhxTabsService)
    .tabs()
    .map((tab) => tab.id);
}

async function activate(id: string): Promise<void> {
  const found = TestBed.inject(PhxTabsService)
    .tabs()
    .find((tab) => tab.id === id);
  if (found === undefined) {
    throw new Error(`no tab ${id}`);
  }
  await TestBed.inject(KeelWorkspace).activate(found);
  await settle();
}

function close(id: string): void {
  const found = TestBed.inject(PhxTabsService)
    .tabs()
    .find((tab) => tab.id === id);
  if (found === undefined) {
    throw new Error(`no tab ${id}`);
  }
  TestBed.inject(KeelWorkspace).close(found);
}

function unloadHeld(): boolean {
  const event = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(event);
  return event.defaultPrevented;
}

describe('input kept by the workspace', () => {
  beforeEach(async () => {
    localStorage.clear();
    made.length = 0;
    destroyed.length = 0;
    const funcs = ['demo.draft.edit', 'demo.other.list', 'demo.note.list', 'demo.note.edit'];
    const boot = read<Boot>(BOOT);
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        provideRouter(ROUTES, ...keelRouterFeatures()),
        { provide: RouteReuseStrategy, useClass: KeelRouteReuse },
        provideKeelViews(funcs.map((func) => ({ func, component: DraftComponent }))),
        {
          provide: KeelClient,
          useValue: new KeelMockClient({
            boot: { ...boot, menu: MENU, views: funcs },
            descriptors: [split(), read<Descriptor>(ZONE_EDIT)],
            catalogue: {
              lang: 'en',
              messages: { keel: { shell: { unsaved: { text: 'one', text_many: '{count}' } } } },
            },
            answers: {
              'keel.account.options': answered({ data: [], more: false }),
              'dns.zone.list': answered({
                data: [
                  { id: ZONE, name: 'chosen.example', state: 'active', serial: 1 },
                  { id: OTHER_ZONE, name: 'other.example', state: 'active', serial: 1 },
                ],
                total: 2,
                totals: null,
              }),
            },
          }),
        },
        { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    TestBed.inject(KeelWorkspace);
    harness = await RouterTestingHarness.create();
  });

  afterEach(() => {
    TestBed.inject(PhxConfirmService).closeAll();
    TestBed.resetTestingModule();
    localStorage.clear();
  });

  it('a screen with input stays alive while another tab is shown, one without it does not', async () => {
    await go(DRAFT);
    await go(OTHER);
    await activate(DRAFT);
    expect(made).toHaveLength(3);
    type('kept');

    await activate(OTHER);
    expect(questions()).toBe(0);
    expect(unloadHeld()).toBe(true);
    await activate(DRAFT);
    expect(input().value).toBe('kept');
    expect(made).toHaveLength(4);
    expect(destroyed).not.toContain(made[2]);
  });

  it('closing a tab with input asks, Stay keeps it and Leave destroys it', async () => {
    await go(DRAFT);
    type('kept');
    await go(OTHER);

    close(DRAFT);
    await answer(false);
    expect(ids()).toEqual([DRAFT, OTHER]);
    expect(destroyed).not.toContain(made[0]);

    close(DRAFT);
    await answer(true);
    expect(ids()).toEqual([OTHER]);
    expect(destroyed).toContain(made[0]);
    expect(unloadHeld()).toBe(false);
  });

  it('another address in the same tab asks, and Stay keeps the address and the input', async () => {
    await go(NOTE);
    type('kept');

    const refused = TestBed.inject(Router).navigateByUrl(NOTES);
    await settle();
    await answer(false);
    expect(await refused).toBe(false);
    expect(TestBed.inject(Router).url).toBe(NOTE);
    expect(input().value).toBe('kept');

    const accepted = TestBed.inject(Router).navigateByUrl(NOTES);
    await settle();
    await answer(true);
    expect(await accepted).toBe(true);
    expect(destroyed).toContain(made[0]);
    expect(input().value).toBe('');
  });

  it('a leave of the screen itself asks nothing', async () => {
    await go(OTHER);
    await TestBed.inject(KeelNavigation).screen({ screen: 'demo.draft.edit', params: {} });
    await settle();
    type('agreed');

    made[1]?.navigation.leave();
    await settle();
    expect(questions()).toBe(0);
    expect(ids()).toEqual([OTHER]);
    expect(destroyed).toContain(made[1]);
  });

  it('a kept screen cannot close the tab that is shown, and is loaded anew afterwards', async () => {
    await go(OTHER);
    await TestBed.inject(KeelNavigation).screen({ screen: 'demo.draft.edit', params: {} });
    await settle();
    type('saved later');
    await go(NOTE);
    const tabs = ids();

    made[1]?.navigation.leave();
    await settle();
    expect(ids()).toEqual(tabs);
    expect(TestBed.inject(Router).url).toBe(NOTE);

    await activate(DRAFT);
    expect(destroyed).toContain(made[1]);
    expect(input().value).toBe('');
  });

  it('back, Stay, back, Leave ends on the previous address', async () => {
    TestBed.inject(Router).setUpLocationChangeListener();
    const location = TestBed.inject(Location);
    await go(NOTES);
    await go(NOTE);
    type('kept');

    location.back();
    await settle();
    await answer(false);
    expect(location.path()).toBe(NOTE);
    expect(input().value).toBe('kept');

    location.back();
    await settle();
    await answer(true);
    expect(location.path()).toBe(NOTES);
    expect(TestBed.inject(Router).url).toBe(NOTES);
  });

  it('a menu item that takes over a tab with input asks, Stay keeps it and Leave closes it', async () => {
    await go(DRAFT);
    type('kept');
    const choose = (): Promise<boolean> =>
      TestBed.inject(KeelWorkspace).openFunc({ func: 'demo.other.list', url: OTHER });

    const refused = choose();
    await settle();
    await answer(false);
    expect(await refused).toBe(false);
    expect(ids()).toEqual([DRAFT]);
    expect(TestBed.inject(Router).url).toBe(DRAFT);
    expect(input().value).toBe('kept');

    const accepted = choose();
    await settle();
    await answer(true);
    expect(await accepted).toBe(true);
    expect(ids()).toEqual([OTHER]);
    expect(destroyed).toContain(made[0]);
  });

  it('a menu item asks about the input of a sleeping tab it takes over', async () => {
    await go(DRAFT);
    type('asleep');
    await go(OTHER);
    const workspace = TestBed.inject(KeelWorkspace);
    const [, other] = TestBed.inject(PhxTabsService).tabs();
    workspace.pin({ tab: other, pinned: true });

    void workspace.openFunc({ func: 'demo.note.list', url: NOTES });
    await settle();
    await answer(true);
    expect(ids()).toEqual([OTHER, '/notes']);
    expect(destroyed).toContain(made[0]);
  });

  it('back over a taken over tab asks about the input of the current one', async () => {
    TestBed.inject(Router).setUpLocationChangeListener();
    const location = TestBed.inject(Location);
    await go(DRAFT);
    await TestBed.inject(KeelWorkspace).openFunc({ func: 'demo.other.list', url: OTHER });
    await settle();
    type('kept');

    location.back();
    await settle();
    await answer(false);
    expect(location.path()).toBe(OTHER);
    expect(ids()).toEqual([OTHER]);
    expect(input().value).toBe('kept');

    location.back();
    await settle();
    await answer(true);
    expect(location.path()).toBe(DRAFT);
    expect(ids()).toEqual([DRAFT]);
  });

  it('a second back while the question is open leaves the history whole', async () => {
    TestBed.inject(Router).setUpLocationChangeListener();
    const location = TestBed.inject(Location);
    await go(`${NOTES}?selected=1`);
    await go(NOTES);
    await go(NOTE);
    type('kept');

    location.back();
    await settle();
    location.back();
    await settle();
    expect(questions()).toBe(0);
    expect(location.path()).toBe(NOTE);
    expect(input().value).toBe('kept');

    location.back();
    await settle();
    await answer(true);
    expect(location.path()).toBe(NOTES);
  });

  it('an agreed exit asks nothing and keeps nothing', async () => {
    await go(NOTE);
    type('given away');

    await TestBed.inject(KeelNavigation).screen({
      screen: 'demo.note.list',
      params: {},
      agreed: true,
    });
    await settle();
    expect(questions()).toBe(0);
    expect(destroyed).toContain(made[0]);
    expect(unloadHeld()).toBe(false);
  });

  it('closing all tabs asks once and names how many hold input', async () => {
    await go(DRAFT);
    type('one');
    await go(OTHER);
    type('two');
    await go(NOTE);
    const open = jest.spyOn(TestBed.inject(PhxConfirmService), 'open');

    TestBed.inject(KeelWorkspace).closeAll();
    expect(open.mock.calls).toEqual([[expect.objectContaining({ text: '2' })]]);
    await answer(true);
    expect(questions()).toBe(0);
    expect(ids()).not.toContain(DRAFT);
    expect(ids()).not.toContain(OTHER);
  });

  it('signing out asks once about every tab, a sleeping one too', async () => {
    await go(DRAFT);
    type('asleep');
    await go(OTHER);
    type('shown');
    const leave = jest.fn(() => void TestBed.inject(Router).navigateByUrl('/logout'));
    const open = jest.spyOn(TestBed.inject(PhxConfirmService), 'open');

    TestBed.inject(KeelWorkspace).signOut(leave);
    await answer(false);
    expect(leave).not.toHaveBeenCalled();

    TestBed.inject(KeelWorkspace).signOut(leave);
    await answer(true);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(open.mock.calls.map(([asked]) => asked)).toEqual([
      expect.objectContaining({ text: '2' }),
      expect.objectContaining({ text: '2' }),
    ]);
    expect(TestBed.inject(Router).url).toBe('/logout');
  });

  it('the cross of a form with input asks, and so does its Cancel', async () => {
    await go(OTHER);
    await go(FORM);
    await settle();
    type('typed.example', NAME);

    await press('keel-form .header__close');
    await answer(false);
    expect(input(NAME).value).toBe('typed.example');

    await press('keel-form button.cancel');
    await answer(false);
    expect(input(NAME).value).toBe('typed.example');

    await press('keel-form button.cancel');
    await answer(true);
    expect(questions()).toBe(0);
    expect(ids()).toEqual([OTHER]);
  });

  it('choosing another row asks before the detail is loaded anew', async () => {
    await go(`${ZONES}?selected=${ZONE}`);
    await settle();
    type('typed.example', NAME);

    await press(ZONE_ROWS, 1);
    await answer(false);
    expect(TestBed.inject(Router).url).toBe(`${ZONES}?selected=${ZONE}`);
    expect(input(NAME).value).toBe('typed.example');

    await press(ZONE_ROWS, 1);
    await answer(true);
    expect(questions()).toBe(0);
    expect(TestBed.inject(Router).url).toBe(`${ZONES}?selected=${OTHER_ZONE}`);
  });

  it('dropping the boot destroys what was kept', async () => {
    await go(DRAFT);
    type('gone');
    await go(OTHER);

    TestBed.inject(KeelBoot).drop();
    flush();
    expect(destroyed).toContain(made[0]);
  });
});
