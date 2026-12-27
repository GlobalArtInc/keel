import { ApplicationRef, signal, type Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KeelAside,
  KeelListComponent,
  KeelNavigation,
  type KeelAsideRows,
  type Row,
  type ScreenTarget,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { delay } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

const POD = 'demo.pod.get';
const NODE = 'demo.node.get';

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
    columns: [
      { key: 'name', type: 'link', primary: true, to: { screen: POD, params: { id: '$id' } } },
      { key: 'node', type: 'link', to: { screen: NODE, params: { id: '$node' } } },
    ],
  },
};

const ROWS: Row[] = [
  { id: 'p1', name: 'alpha', node: 'n1' },
  { id: 'p2', name: 'beta', node: 'n2' },
];

function page(rows: readonly Row[], total = rows.length): Envelope {
  return { ok: true, data: { data: rows, total, totals: null }, meta: { requestId: 'req' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

async function render(
  descriptor: Descriptor = PODS,
  answers: Envelope | Envelope[] = page(ROWS),
  providers: Provider[] = [],
  params: Record<string, unknown> = {},
): Promise<ComponentFixture<KeelListComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      {
        provide: KeelClient,
        useValue: new KeelMockClient({
          boot: BOOT,
          descriptors: [descriptor],
          catalogue: { lang: 'en', messages: {} },
          answers: { [descriptor.name]: answers },
        }),
      },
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
  fixture.componentRef.setInput('params', params);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function anchor(fixture: ComponentFixture<unknown>, row: number, key: string): HTMLAnchorElement {
  const cells = (fixture.nativeElement as HTMLElement).querySelectorAll(
    `.body .row [data-column="${key}"] a.link`,
  );
  return cells[row] as HTMLAnchorElement;
}

function click(element: HTMLElement, init: MouseEventInit = {}): boolean {
  let prevented = false;
  element.addEventListener(
    'click',
    (event) => {
      prevented = event.defaultPrevented;
      event.preventDefault();
    },
    { once: true },
  );
  element.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...init }));
  return prevented;
}

class StubAside extends KeelAside {
  readonly row = signal<string | null>(null);
  readonly opened: [string, ScreenTarget][] = [];
  readonly names: (string | undefined)[] = [];
  rows: KeelAsideRows | null = null;

  open(row: string, target: ScreenTarget, label?: string): Promise<boolean> {
    this.opened.push([row, target]);
    this.names.push(label);
    this.row.set(row);
    return Promise.resolve(true);
  }

  attach(rows: KeelAsideRows): () => void {
    this.rows = rows;
    return () => {
      this.rows = null;
    };
  }

  attached(): KeelAsideRows {
    if (this.rows === null) {
      throw new Error('the list is not attached');
    }
    return this.rows;
  }
}

function detailed(params: Record<string, unknown>): Descriptor {
  return { ...PODS, ui: { ...PODS.ui!, detail: { screen: POD, params } } };
}

async function beside(
  aside: StubAside,
  descriptor: Descriptor = detailed({ id: '$id' }),
  answers: Envelope | Envelope[] = page(ROWS),
  params: Record<string, unknown> = {},
): Promise<ComponentFixture<KeelListComponent>> {
  return render(descriptor, answers, [{ provide: KeelAside, useValue: aside }], params);
}

function rowsOf(fixture: ComponentFixture<unknown>): HTMLElement[] {
  return [...(fixture.nativeElement as HTMLElement).querySelectorAll<HTMLElement>('.body .row')];
}

beforeEach(() => QuietEventSource.reset());

afterEach(() => {
  TestBed.resetTestingModule();
});

describe('the links of a list', () => {
  it('carry the address of their screen and leave a click with a modifier to the browser', async () => {
    const fixture = await render();
    const opened = jest.spyOn(TestBed.inject(KeelNavigation), 'object').mockResolvedValue(true);
    expect(anchor(fixture, 0, 'name').getAttribute('href')).toBe('/f/demo.pod.get?id=p1');
    expect(anchor(fixture, 1, 'node').getAttribute('href')).toBe('/f/demo.node.get?id=n2');

    for (const modifier of ['ctrlKey', 'metaKey', 'shiftKey'] as const) {
      expect(click(anchor(fixture, 0, 'name'), { [modifier]: true })).toBe(false);
    }
    expect(opened).not.toHaveBeenCalled();

    expect(click(anchor(fixture, 0, 'name'))).toBe(true);
    expect(opened).toHaveBeenCalledWith({ screen: POD, params: { id: 'p1' } }, 'alpha');
  });

  it('builds the address of a cell once and again after the params of the screen change', async () => {
    const fixture = await render();
    const list = fixture.componentInstance;
    const built = jest.spyOn(TestBed.inject(KeelNavigation), 'url');
    const row: Row = { id: 'p9', name: 'iota', node: 'n9' };

    expect(list['linkHref']('name', row)).toBe('/f/demo.pod.get?id=p9');
    expect(list['linkHref']('name', row)).toBe('/f/demo.pod.get?id=p9');
    expect(built).toHaveBeenCalledTimes(1);

    fixture.componentRef.setInput('params', { cluster: 'c1' });
    built.mockClear();
    list['linkHref']('name', row);
    expect(built).toHaveBeenCalledTimes(1);
  });
});

describe('a list with a panel beside it', () => {
  it('hands a row and every link of it to the panel', async () => {
    const aside = new StubAside();
    const fixture = await beside(aside);
    const scrolled = jest.fn();
    HTMLElement.prototype.scrollIntoView = scrolled;

    rowsOf(fixture)[1].click();
    await settle(fixture);
    click(anchor(fixture, 0, 'name'));
    await settle(fixture);
    expect(aside.opened).toEqual([
      ['p2', { screen: POD, params: { id: 'p2' } }],
      ['p1', { screen: POD, params: { id: 'p1' } }],
    ]);
    expect(rowsOf(fixture).map((row) => row.getAttribute('aria-current'))).toEqual(['true', null]);
    expect(scrolled).toHaveBeenLastCalledWith({ block: 'nearest' });

    click(anchor(fixture, 0, 'node'));
    await settle(fixture);
    expect(aside.opened.at(-1)).toEqual(['p1', { screen: NODE, params: { id: 'n1' } }]);

    aside.attached().focus('p2');
    expect(document.activeElement).toBe(rowsOf(fixture)[1]);

    Reflect.deleteProperty(HTMLElement.prototype, 'scrollIntoView');
    fixture.destroy();
    expect(aside.rows).toBeNull();
  });

  it('names a row for the panel by its main column and by its key without one', async () => {
    const aside = new StubAside();
    const rows = page([ROWS[0], { id: 'p2', name: '', node: 'n2' }]);
    const fixture = await beside(aside, detailed({ id: '$id' }), rows);

    rowsOf(fixture)[0].click();
    rowsOf(fixture)[1].click();

    expect(aside.names).toEqual(['alpha', 'p2']);
  });

  it('opens a browser tab for a row clicked with a modifier or the middle button', async () => {
    const aside = new StubAside();
    const fixture = await beside(aside);
    const tab = jest.spyOn(window, 'open').mockReturnValue(null);

    rowsOf(fixture)[0].dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
    rowsOf(fixture)[1].dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));

    expect(tab.mock.calls).toEqual([
      ['/f/demo.pod.get?id=p1', '_blank', 'noopener'],
      ['/f/demo.pod.get?id=p2', '_blank', 'noopener'],
    ]);
    expect(aside.opened).toEqual([]);
    tab.mockRestore();
  });

  it('crosses the edge of a page and answers from the numbers of the page whether there is more', async () => {
    const aside = new StubAside();
    const next = [{ id: 'p3', name: 'gamma', node: 'n3' }];
    const fixture = await beside(aside, detailed({ id: '$id' }), [
      page(ROWS, 27),
      page(next, 27),
      page(ROWS, 27),
    ]);
    const rows = aside.attached();

    expect(rows.has('p1', -1)).toBe(false);
    expect(rows.has('p2', 1)).toBe(true);
    expect(await rows.beside('p1', 1)).toBe('p2');
    expect(await rows.beside('p2', 1)).toBe('p3');
    await settle(fixture);
    expect(rows.has('p3', 1)).toBe(false);
    expect(await rows.beside('p3', 1)).toBeNull();
    expect(await rows.beside('p3', -1)).toBe('p2');
  });

  it('says there is no neighbour only once the page it left is back', async () => {
    const aside = new StubAside();
    const first = page([ROWS[0], { id: 'p2', name: 'beta' }], 27);
    const second = page([{ id: 'p3', name: 'gamma' }], 27);
    await beside(aside, detailed({ id: '$node' }), [first, second, first]);
    const client = TestBed.inject(KeelClient);
    const answer = client.call.bind(client);
    jest
      .spyOn(client, 'call')
      .mockImplementation((func, params, options) => answer(func, params, options).pipe(delay(0)));
    const rows = aside.attached();

    expect(await rows.beside('p1', 1)).toBeNull();
    expect(rows.has('p1', 1)).toBe(true);
  });

  it('gives the focus to the table when the row to give it back to is gone', async () => {
    const aside = new StubAside();
    const fixture = await beside(aside, detailed({ id: '$id' }), [page(ROWS), page([ROWS[1]])]);
    fixture.componentInstance.refresh();
    await settle(fixture);

    aside.attached().focus('p1');

    const table = (fixture.nativeElement as HTMLElement).querySelector('[role="table"]');
    expect(table).not.toBeNull();
    expect(document.activeElement).toBe(table);
  });

  it('has no neighbour for a row that left the list', async () => {
    const aside = new StubAside();
    const fixture = await beside(aside, detailed({ id: '$id' }), [page(ROWS), page([ROWS[1]])]);
    aside.row.set('p1');
    fixture.componentInstance.refresh();
    await settle(fixture);

    expect(aside.attached().has('p1', 1)).toBe(false);
    expect(await aside.attached().beside('p1', 1)).toBeNull();
    expect(rowsOf(fixture).map((row) => row.getAttribute('aria-current'))).toEqual([null]);
  });

  it('fills the detail from the key, the screen and a field, and has none while the field is empty', async () => {
    const aside = new StubAside();
    const descriptor = detailed({ id: '$node', cluster: '$screen.params.cluster', of: '$id' });
    const rows = page([ROWS[0], { id: 'p2', name: 'beta' }]);
    const fixture = await beside(aside, descriptor, rows, { cluster: 'c1' });

    expect(aside.attached().target('p1')).toEqual({
      screen: POD,
      params: { id: 'n1', cluster: 'c1', of: 'p1' },
    });
    expect(aside.attached().target('p2')).toBeNull();
    rowsOf(fixture)[1].click();
    expect(aside.opened).toEqual([]);
  });

  it('shows a row without a target as closed and walks past it, to another page if need be', async () => {
    const aside = new StubAside();
    const first = page([ROWS[0], { id: 'p2', name: 'beta' }], 27);
    const second = page(
      [
        { id: 'p3', name: 'gamma' },
        { id: 'p4', name: 'delta', node: 'n4' },
      ],
      27,
    );
    const fixture = await beside(aside, detailed({ id: '$node' }), [first, second, first]);
    const rows = aside.attached();

    expect(rowsOf(fixture).map((row) => row.hasAttribute('data-closed'))).toEqual([false, true]);
    expect(rows.has('p1', 1)).toBe(true);
    expect(await rows.beside('p1', 1)).toBe('p4');
    await settle(fixture);
    expect(await rows.beside('p4', -1)).toBe('p1');
  });

  it('stays as it was without a panel to stand in', async () => {
    const fixture = await render(detailed({ id: '$id' }));
    const opened = jest.spyOn(TestBed.inject(KeelNavigation), 'object').mockResolvedValue(true);

    rowsOf(fixture)[1].click();

    expect(opened).toHaveBeenCalledWith({ screen: POD, params: { id: 'p2' } }, 'beta');
    expect(rowsOf(fixture)[1].getAttribute('aria-current')).toBeNull();
  });
});
