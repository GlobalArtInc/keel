import { ApplicationRef, signal, type Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_SCREEN_DEPTH,
  KEEL_WORKSPACE,
  KeelAside,
  KeelListComponent,
  type KeelAsideRows,
  type KeelWorkspaceHost,
  type Row,
  type WorkspaceListState,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { EMPTY } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

const PODS: Descriptor = {
  keel: 1,
  name: 'demo.pod.list',
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  params: true,
  result: true,
  ui: {
    title: 'demo.pod.list.title',
    search: ['name'],
    paging: 'scroll',
    columns: [{ key: 'name', type: 'text', primary: true }],
  },
};

const MESSAGES = {
  keel: {
    list: {
      selectedOf: '{count} of {total}',
      truncated: 'Showing {shown} of {total}. Narrow the search to see the rest.',
    },
  },
};

const TWO = pods(2);

function pods(count: number): Row[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `p${index + 1}`,
    name: `pod-${index + 1}`,
  }));
}

function page(rows: readonly Row[], total = rows.length): Envelope {
  return { ok: true, data: { data: rows, total, totals: null }, meta: { requestId: 'req' } };
}

function failure(): Envelope {
  return { ok: false, error: { code: 'unavailable', key: 'keel.error.unavailable' } };
}

function mockOf(answers: Envelope | Envelope[], descriptor: Descriptor = PODS): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [descriptor],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { [descriptor.name]: answers },
  });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

async function render(
  mock: KeelMockClient,
  inputs: Record<string, unknown> = {},
  providers: Provider[] = [],
  descriptor: Descriptor = PODS,
): Promise<ComponentFixture<KeelListComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      ...providers,
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  for (const [name, value] of Object.entries(inputs)) {
    fixture.componentRef.setInput(name, value);
  }
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function asked(mock: KeelMockClient): unknown[] {
  return mock.callsOf('demo.pod.list').map((call) => call.params);
}

function textOf(fixture: ComponentFixture<unknown>): string {
  return (fixture.nativeElement as HTMLElement).textContent ?? '';
}

function field(fixture: ComponentFixture<unknown>): HTMLInputElement {
  const input = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
    'phx-searchbar input',
  );
  if (input === null) {
    throw new Error('no search field');
  }
  return input;
}

function press(target: Element, key: string, code = ''): void {
  target.dispatchEvent(
    new KeyboardEvent('keydown', { key, code, bubbles: true, cancelable: true }),
  );
}

class StubAside extends KeelAside {
  readonly row = signal<string | null>(null);
  rows: KeelAsideRows | null = null;

  open(): Promise<boolean> {
    return Promise.resolve(true);
  }

  attach(rows: KeelAsideRows): () => void {
    this.rows = rows;
    return () => {
      this.rows = null;
    };
  }
}

function workspaceOf(saved: WorkspaceListState, saves: WorkspaceListState[]): Provider[] {
  const host: KeelWorkspaceHost = {
    activeId: () => 'tab',
    expectChild: () => undefined,
    retitle: () => undefined,
    leaveChild: () => false,
    canLeave: () => false,
    refreshes: EMPTY,
    listState: () => saved,
    saveListState: (_tab, _func, state) => saves.push(state),
  };
  return [
    { provide: KEEL_SCREEN_DEPTH, useValue: 0 },
    { provide: KEEL_WORKSPACE, useValue: host },
  ];
}

beforeEach(() => QuietEventSource.reset());

afterEach(() => {
  TestBed.resetTestingModule();
});

describe('a list read by scrolling', () => {
  it('asks for a step of rows and draws no page numbers', async () => {
    const mock = mockOf(page(TWO));
    const fixture = await render(mock);

    expect(asked(mock)).toEqual([{ page: 1, pageSize: 200 }]);
    expect((fixture.nativeElement as HTMLElement).querySelector('phx-pagination')).toBeNull();
  });

  it('keeps its pages while it is picked from', async () => {
    const mock = mockOf(page(TWO));
    await render(mock, { picking: true });

    expect(asked(mock)).toEqual([{ page: 1, pageSize: 25 }]);
  });

  it('says how much is shown once the limit is reached', async () => {
    const fixture = await render(mockOf(page(pods(1000), 4210)));

    expect(textOf(fixture)).toContain('Showing 1000 of 4210. Narrow the search to see the rest.');
  }, 30_000);

  it('keeps the search open, takes the cursor on a slash and gives it up on the second Escape', async () => {
    const mock = mockOf(page(TWO));
    const fixture = await render(mock, { params: { search: 'pod' } });
    const input = field(fixture);
    expect((fixture.nativeElement as HTMLElement).querySelector('.expander')).toBeNull();

    const open = document.body.appendChild(document.createElement('div'));
    open.setAttribute('aria-modal', 'true');
    press(document.body, '/');
    expect(document.activeElement).not.toBe(input);
    open.remove();

    press(document.body, '/');
    expect(document.activeElement).toBe(input);

    input.blur();
    press(document.body, '.', 'Slash');
    expect(document.activeElement).toBe(input);

    press(input, 'Escape');
    await settle(fixture);
    expect(input.value).toBe('');
    expect(asked(mock).at(-1)).toEqual({ page: 1, pageSize: 200 });
    expect(document.activeElement).toBe(input);

    press(input, 'Escape');
    expect(document.activeElement).not.toBe(input);
  });

  it('leaves a slash to another field and to a list under an inert element', async () => {
    const fixture = await render(mockOf(page(TWO)), { params: { search: 'pod' } });
    const input = field(fixture);

    const other = document.body.appendChild(document.createElement('input'));
    other.focus();
    press(other, '/');
    expect(document.activeElement).toBe(other);
    other.remove();

    const cover = document.body.appendChild(document.createElement('div'));
    cover.setAttribute('inert', '');
    cover.appendChild(fixture.nativeElement);
    press(document.body, '/');
    expect(document.activeElement).not.toBe(input);

    cover.removeAttribute('inert');
    press(document.body, '/');
    expect(document.activeElement).toBe(input);
    cover.remove();
  });

  it('neither restores nor saves a page number', async () => {
    const saves: WorkspaceListState[] = [];
    const mock = mockOf(page(TWO, 4210));
    await render(mock, {}, workspaceOf({ search: '', sort: null, filters: [], page: 3 }, saves));

    expect(asked(mock)).toEqual([{ page: 1, pageSize: 200 }]);
    expect(saves.at(-1)?.page).toBe(1);
  });

  it('loads further rows for the panel downwards and has none above the first', async () => {
    const aside = new StubAside();
    const mock = mockOf([page(TWO, 3), page(pods(3))]);
    const detailed = { ...PODS, ui: { ...PODS.ui!, detail: { screen: 'demo.pod.get' } } };
    const fixture = await render(mock, {}, [{ provide: KeelAside, useValue: aside }], detailed);

    expect(aside.rows?.has('p1', -1)).toBe(false);
    expect(aside.rows?.has('p2', 1)).toBe(true);
    expect(await aside.rows?.beside('p2', 1)).toBe('p3');
    await settle(fixture);
    expect(asked(mock).at(-1)).toEqual({ page: 1, pageSize: 400 });
    expect(aside.rows?.has('p3', 1)).toBe(false);
  });

  it('keeps the selection over a refresh and survives a failed one', async () => {
    const mock = mockOf([page(TWO), failure(), page(TWO)]);
    const fixture = await render(mock);
    const list = fixture.componentInstance;
    list.selection.set(new Set(['p2']));

    list.refresh();
    await settle(fixture);
    list.refresh();
    await settle(fixture);

    expect(asked(mock)).toHaveLength(3);
    expect(list.selection()).toEqual(new Set(['p2']));
    expect(list.bareEmptyShown()).toBe(true);
  });

  it('tells the selected of the total while not every row is loaded', async () => {
    const fixture = await render(mockOf(page(TWO, 4210)));

    fixture.componentInstance.selection.set(new Set(['p1', 'p2']));
    await settle(fixture);

    expect(textOf(fixture)).toContain('2 of 4210');
  });
});
