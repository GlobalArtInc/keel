import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Component, DestroyRef, inject } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import {
  RouteReuseStrategy,
  Router,
  provideRouter,
  withComponentInputBinding,
  type Routes,
} from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuGroup } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  provideKeelViews,
  type KeelUnsaved,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxTabsService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { screenRoutes } from './routes';
import { KeelRouteReuse } from './workspace/reuse';
import { KeelWorkspace } from './workspace/workspace';

const BOOT = resolve(__dirname, '../../../../../contracts/fixtures/boot.json');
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

let harness: RouterTestingHarness;

async function settle(): Promise<void> {
  for (let round = 0; round < 2; round++) {
    TestBed.flushEffects();
    harness.fixture.detectChanges();
    await new Promise<void>((done) => setTimeout(done, 0));
  }
  harness.fixture.detectChanges();
}

async function go(url: string): Promise<void> {
  await TestBed.inject(Router).navigateByUrl(url);
  await settle();
}

function input(): HTMLInputElement {
  const found = (harness.fixture.nativeElement as HTMLElement).querySelector('input');
  if (found === null) {
    throw new Error('no input');
  }
  return found;
}

function type(text: string): void {
  input().value = text;
  input().dispatchEvent(new Event('input'));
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
    const boot = JSON.parse(readFileSync(BOOT, 'utf8')) as Boot;
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        provideRouter(ROUTES, withComponentInputBinding()),
        { provide: RouteReuseStrategy, useClass: KeelRouteReuse },
        provideKeelViews(funcs.map((func) => ({ func, component: DraftComponent }))),
        {
          provide: KeelClient,
          useValue: new KeelMockClient({
            boot: { ...boot, menu: MENU, views: funcs },
            catalogue: { lang: 'en', messages: {} },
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

  it('dropping the boot destroys what was kept', async () => {
    await go(DRAFT);
    type('gone');
    await go(OTHER);

    TestBed.inject(KeelBoot).drop();
    TestBed.flushEffects();
    expect(destroyed).toContain(made[0]);
  });
});
