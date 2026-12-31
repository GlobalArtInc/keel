import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { BreakpointObserver } from '@angular/cdk/layout';
import { ApplicationRef, Component, input, type Type } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Column, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KeelListCellDirective,
  KeelListComponent,
  needsOf,
  toColumn,
  type Row,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { of } from 'rxjs';
import { PREF_GET, PREF_SET, columnsKeyOf } from './order';

const CONTRACTS = resolve(__dirname, '../../../../../../contracts');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(CONTRACTS, name), 'utf8')) as T;
}

const BOOT = load<Boot>('fixtures/boot.json');
const SERVED = load<Descriptor>('dump/admin/functions/auth.method.list.json');

const COLUMNS: Column[] = [
  {
    key: 'name',
    type: 'link',
    primary: true,
    icon_from: 'icon',
    to: { screen: 'auth.method.update', params: { id: '$id' } },
    links: [{ when: { truthy: 'builtin' } }],
  },
  {
    key: 'state',
    type: 'status',
    map: { on: 'success', off: 'neutral' },
  },
  { key: 'lastSignIn', type: 'datetime', empty_text: 'auth.method.never' },
];

const METHODS: Descriptor = {
  ...SERVED,
  ui: {
    title: 'auth.method.list.title',
    columns: COLUMNS,
    actions: [
      { id: 'create', role: 'new', screen: 'auth.method.create' },
      {
        id: 'enable',
        role: 'button',
        function: 'auth.method.enable',
        params: { id: '$id' },
        hidden_if: { ne: ['state', 'off'] },
        row_only: true,
      },
      {
        id: 'disable',
        role: 'button',
        function: 'auth.method.disable',
        params: { id: '$id' },
        confirm: true,
        hidden_if: { eq: ['state', 'off'] },
        row_only: true,
      },
      { id: 'delete', role: 'delete', function: 'auth.method.delete', confirm: true },
    ],
    row_actions: ['enable', 'disable', 'delete'],
  },
};

const ROWS: Row[] = [
  {
    id: 'password',
    icon: 'lock',
    name: 'Password',
    state: 'on',
    lastSignIn: '2026-12-25T09:49:00Z',
    builtin: true,
  },
  {
    id: 'facebook',
    icon: 'facebook',
    name: 'Facebook',
    state: 'off',
    stateText: 'off with Password and every method that needs it',
    lastSignIn: null,
    builtin: false,
  },
];

const MESSAGES = {
  auth: {
    method: {
      'list.title': 'Sign-in methods',
      never: 'Never',
      action: { create: 'Add a method', enable: 'Turn on', disable: 'Turn off', delete: 'Delete' },
    },
  },
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

const WORDED: Descriptor = {
  ...METHODS,
  ui: {
    title: 'auth.method.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true, icon_from: 'icon' },
      { key: 'lastSignIn', type: 'datetime', empty_text: 'auth.method.never' },
      { key: 'value', type: 'text' },
      { key: 'kind', type: 'tag', empty_text: 'auth.method.never' },
    ],
  },
};

const TAGGED: Descriptor = {
  ...METHODS,
  ui: {
    title: 'auth.method.list.title',
    columns: [
      { key: 'kind', type: 'tag', empty_text: 'auth.method.never' },
      { key: 'group', type: 'tag' },
      { key: 'value', type: 'text' },
      { key: 'origin', type: 'tag', empty_text: 'auth.method.never' },
      { key: 'spare', type: 'text' },
    ],
  },
};

const NARROW = {
  provide: BreakpointObserver,
  useValue: {
    observe: () => of({ matches: true, breakpoints: {} }),
    isMatched: () => true,
  },
};

const PREFS: Descriptor[] = [PREF_GET, PREF_SET].map((name) => ({
  ...SERVED,
  name,
  module: 'settings',
  kind: name === PREF_GET ? 'get' : 'form',
  mode: name === PREF_GET ? 'read' : 'write',
  key: null,
  ui: null,
}));

@Component({
  imports: [KeelListComponent, KeelListCellDirective],
  template: `
    <keel-list [descriptor]="descriptor()" [compact]="compact()">
      <ng-template keelListCell="state" let-value>
        <mark>own {{ value }}</mark>
      </ng-template>
    </keel-list>
  `,
})
class OwnStateComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly compact = input<number | null>(null);
}

async function render<T = KeelListComponent>(
  descriptor: Descriptor,
  compact: number | null = null,
  narrow = false,
  pref: Record<string, string[]> | null = null,
  shown = KeelListComponent as unknown as Type<T>,
): Promise<ComponentFixture<T>> {
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      ...(narrow ? [NARROW] : []),
      {
        provide: KeelClient,
        useValue: new KeelMockClient({
          boot: BOOT,
          descriptors: pref === null ? [descriptor] : [descriptor, ...PREFS],
          catalogue: { lang: 'en', messages: MESSAGES },
          answers: {
            'auth.method.list': ok({ data: ROWS, total: ROWS.length }),
            [PREF_GET]: ok({ key: columnsKeyOf(descriptor.name), value: pref }),
          },
        }),
      },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(shown);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.componentRef.setInput('compact', compact);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  if (pref !== null) {
    await settle(fixture);
  }
  return fixture;
}

function cell(element: HTMLElement, row: number, key: string): HTMLElement {
  const rows = [...element.querySelectorAll('[role="row"][aria-rowindex]')].filter(
    (entry) => entry.querySelector('[role="cell"], [role="rowheader"]') !== null,
  );
  const found = rows[row]?.querySelector<HTMLElement>(`[data-column="${key}"]`);
  if (!found) {
    throw new Error(`no cell ${key} in row ${row}`);
  }
  return found;
}

function iconOf(element: Element): string | null {
  return element.querySelector('keel-method-icon')?.getAttribute('data-kind') ?? null;
}

describe('the cells and actions of a list with icons, empty words and row only actions', () => {
  afterEach(() => {
    document.querySelector('.cdk-overlay-container')?.replaceChildren();
    TestBed.resetTestingModule();
  });

  it('an icon stands beside the text whether the cell is a link or plain', async () => {
    const element: HTMLElement = (await render(METHODS)).nativeElement;
    const password = cell(element, 0, 'name');
    expect(iconOf(password)).toBe('lock');
    expect(password.querySelector('a')).toBeNull();
    expect(password.querySelector('.plain, .wrapped')?.textContent?.trim()).toBe('Password');
    const facebook = cell(element, 1, 'name');
    expect(iconOf(facebook)).toBe('facebook');
    expect(facebook.querySelector('a.link')?.textContent?.trim()).toBe('Facebook');
  });

  it('an empty value reads as the muted word of the column and a filled one as before', async () => {
    const element: HTMLElement = (await render(METHODS)).nativeElement;
    expect(cell(element, 1, 'lastSignIn').querySelector('.empty')?.textContent).toBe('Never');
    const signed = cell(element, 0, 'lastSignIn');
    expect(signed.querySelector('.empty')).toBeNull();
    expect(signed.textContent).toContain('2026');
  });

  it('a row only action stays out of the panel and stands in the menu of the row', async () => {
    const fixture = await render(METHODS);
    const element: HTMLElement = fixture.nativeElement;
    const panel = [...element.querySelectorAll('phx-page-header button[data-action]')].map(
      (button) => button.getAttribute('data-action'),
    );
    expect(panel).toEqual(['create', 'delete']);
    element.querySelectorAll<HTMLButtonElement>('.kebab')[1]?.click();
    await settle(fixture);
    const menu = [...document.querySelectorAll('.cdk-overlay-container phx-dropdown-item')].map(
      (item) => item.textContent?.trim(),
    );
    expect(menu).toEqual(['Turn on', 'Delete']);
  });

  it('a compact list keeps the icon of the main column and the empty word', async () => {
    const element: HTMLElement = (await render(METHODS, 5)).nativeElement;
    const rows = element.querySelectorAll('keel-compact-table tbody tr');
    expect(iconOf(rows[1] as Element)).toBe('facebook');
    expect(rows[1]?.querySelector('[data-column="lastSignIn"] .empty')?.textContent).toBe('Never');
    expect(rows[0]?.querySelectorAll('keel-method-icon')).toHaveLength(1);
  });

  const besides = (primary: Column): Descriptor => ({
    ...METHODS,
    ui: {
      title: 'auth.method.list.title',
      columns: [primary, { ...COLUMNS[1], beside: true }],
    },
  });

  async function tagged(descriptor: Descriptor, narrow: boolean): Promise<(string | null)[]> {
    TestBed.overrideProvider(BreakpointObserver, {
      useValue: { observe: () => of({ matches: narrow, breakpoints: {} }) },
    });
    const element: HTMLElement = (await render(descriptor)).nativeElement;
    const rows = element.querySelectorAll(
      narrow
        ? '.card__primary'
        : '[role="row"][aria-rowindex] [data-column="name"][role="rowheader"]',
    );
    expect(rows).toHaveLength(2);
    return [...rows].map((row) => row.querySelector('.beside')?.textContent ?? null);
  }

  it('a narrow list tags the main value with a status that is not a success', async () => {
    expect(await tagged(besides(COLUMNS[0] as Column), true)).toEqual([null, 'off']);
  });

  it('a narrow list gives the tag of a row the tone of its status', async () => {
    TestBed.overrideProvider(BreakpointObserver, {
      useValue: { observe: () => of({ matches: true, breakpoints: {} }) },
    });
    const element: HTMLElement = (await render(besides(COLUMNS[0] as Column))).nativeElement;
    const rows = element.querySelectorAll('.card__primary');
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector('.beside')).toBeNull();
    expect(rows[1]?.querySelector('.beside')?.getAttribute('data-tone')).toBe('default');
  });

  it('a narrow list draws the cell of its owner beside the main value', async () => {
    const descriptor = besides(COLUMNS[0] as Column);
    const fixture = await render(descriptor, null, true, null, OwnStateComponent);
    const element: HTMLElement = fixture.nativeElement;
    const drawn = [...element.querySelectorAll('.card__primary')].map(
      (card) => card.querySelector('[data-beside="state"]')?.textContent?.trim() ?? null,
    );
    expect(drawn).toEqual([null, 'own off']);
  });

  it('a narrow list tags a plain main value too', async () => {
    const plain: Column = { key: 'name', type: 'text', primary: true };
    expect(await tagged(besides(plain), true)).toEqual([null, 'off']);
  });

  it('a wide list draws no tag beside the main value', async () => {
    expect(await tagged(besides(COLUMNS[0] as Column), false)).toEqual([null, null]);
  });

  it('the status word of a row comes from text_from, in the cell and in the tag alike', async () => {
    const primary = COLUMNS[0] as Column;
    const worded: Column = { ...(COLUMNS[1] as Column), beside: true, text_from: 'stateText' };
    const descriptor: Descriptor = {
      ...METHODS,
      ui: { title: 'auth.method.list.title', columns: [primary, worded] },
    };
    const scope = { messages: MESSAGES, zone: 'UTC', locale: 'en', choices: () => null };
    const needs = needsOf(descriptor, scope, ROWS);
    expect(toColumn(descriptor, worded, { ...scope, needs }).width).toBeGreaterThan(
      toColumn(descriptor, worded, scope).width as number,
    );
    const element: HTMLElement = (await render(descriptor)).nativeElement;
    expect(cell(element, 0, 'state').textContent?.trim()).toBe('on');
    expect(cell(element, 1, 'state').textContent?.trim()).toBe(
      'off with Password and every method that needs it',
    );
    TestBed.resetTestingModule();
    expect(await tagged(descriptor, true)).toEqual([
      null,
      'off with Password and every method that needs it',
    ]);
  });

  const stated = (state: Partial<Column> = {}, ...more: Column[]): Descriptor => ({
    ...METHODS,
    ui: {
      title: 'auth.method.list.title',
      columns: [COLUMNS[0] as Column, { ...(COLUMNS[1] as Column), ...state }, ...more],
    },
  });

  async function cardStates(descriptor: Descriptor): Promise<(string | undefined)[]> {
    const element: HTMLElement = (await render(descriptor, null, true)).nativeElement;
    expect(element.querySelectorAll('.card__primary')).toHaveLength(2);
    return [...element.querySelectorAll('.card__head .card-state')].map((state) =>
      state.textContent?.trim(),
    );
  }

  it('a collapsed card says the state on its own line when no status is tagged beside', async () => {
    expect(await cardStates(stated())).toEqual(['on', 'off']);
  });

  it('a saved order of the columns keeps the state line of a narrow card', async () => {
    const signed: Column = { key: 'lastSignIn', type: 'datetime' };
    const order = ['name', 'lastSignIn', 'state'];
    const fixture = await render(stated({}, signed), null, true, { order });
    const element: HTMLElement = fixture.nativeElement;
    const lines = [...element.querySelectorAll('.card__head .card-state')];
    expect(lines.map((line) => line.textContent?.trim())).toEqual(['on', 'off']);
    element.querySelector<HTMLButtonElement>('.card__chevron')?.click();
    await settle(fixture);
    const labels = [...element.querySelectorAll('.card_open .card__label')];
    expect(labels.map((label) => label.textContent?.trim().split('.').at(-1))).toEqual([
      'lastSignIn',
      'state',
    ]);
  });

  it('a card has no state line when the user hides the state or the state heads the card', async () => {
    const hidden = await render(stated(), null, true, { hidden: ['state'] });
    const element: HTMLElement = hidden.nativeElement;
    expect(element.querySelectorAll('.card__primary')).toHaveLength(2);
    expect(element.querySelector('.card-state')).toBeNull();
    TestBed.resetTestingModule();
    const heading: Column = { ...(COLUMNS[1] as Column), primary: true };
    const name: Column = { key: 'name', type: 'text' };
    expect(
      await cardStates({
        ...METHODS,
        ui: { title: 'auth.method.list.title', columns: [heading, name] },
      }),
    ).toEqual([]);
  });

  it('a collapsed card says the status column keyed state, else the first status column', async () => {
    const way: Column = { key: 'icon', type: 'status' };
    const state = COLUMNS[1] as Column;
    const listed = (...columns: Column[]): Descriptor => ({
      ...METHODS,
      ui: { title: 'auth.method.list.title', columns: [COLUMNS[0] as Column, ...columns] },
    });
    expect(await cardStates(listed(way, state))).toEqual(['on', 'off']);
    TestBed.resetTestingModule();
    const toned: Column = { ...way, map: { lock: 'warning', facebook: 'success' } };
    expect(await cardStates(listed(toned, { ...state, key: 'stage' }))).toEqual([
      'lock',
      'facebook',
    ]);
  });

  it('a first status column standing in for the state has a line only for a tone that is not neutral', async () => {
    const way: Column = { key: 'icon', type: 'status', map: { lock: 'warning' } };
    const fixture = await render(
      { ...METHODS, ui: { title: 'auth.method.list.title', columns: [COLUMNS[0] as Column, way] } },
      null,
      true,
    );
    const element: HTMLElement = fixture.nativeElement;
    const lines = [...element.querySelectorAll('.card__head .card-state')];
    expect(lines.map((line) => line.textContent?.trim())).toEqual(['lock']);
    element.querySelectorAll<HTMLButtonElement>('.card__chevron')[1]?.click();
    await settle(fixture);
    const field = [...element.querySelectorAll('.card_open .card__row')].find((row) =>
      row.querySelector('.card__label')?.textContent?.endsWith('.icon'),
    );
    expect(field?.querySelector('.value')?.textContent?.trim()).toBe('facebook');
  });

  it('a collapsed card has no state line when any status of the list is tagged beside', async () => {
    const other: Column = { ...(COLUMNS[1] as Column), key: 'origin', beside: true };
    expect(await cardStates(stated({}, other))).toEqual([]);
    TestBed.resetTestingModule();
    expect(await cardStates(stated({ beside: true }))).toEqual([]);
  });

  it('the state line of a card takes its word from text_from as the table does', async () => {
    expect(await cardStates(stated({ text_from: 'stateText' }))).toEqual([
      'on',
      'off with Password and every method that needs it',
    ]);
  });

  const recorded = (...columns: Column[]): Descriptor => ({
    ...METHODS,
    ui: {
      title: 'auth.method.list.title',
      columns: [{ key: 'name', type: 'text', primary: true }, ...columns],
    },
  });

  const RECORD: Column[] = [
    { key: 'icon', type: 'tag', hues: { lock: 3 }, beside: true },
    { key: 'state', type: 'text', under: true },
    { key: 'stateText', type: 'text', under: true },
  ];

  async function cards(descriptor: Descriptor): Promise<Element[]> {
    const element: HTMLElement = (await render(descriptor, null, true)).nativeElement;
    const found = [...element.querySelectorAll('.card__primary')];
    expect(found).toHaveLength(2);
    return found;
  }

  it('a narrow list draws a tag column beside the main value in its hue', async () => {
    const tags = (await cards(recorded(...RECORD))).map((card) =>
      card.querySelector('[data-beside="icon"]'),
    );
    expect(tags.map((tag) => tag?.textContent)).toEqual(['lock', 'facebook']);
    expect(tags.map((tag) => tag?.getAttribute('data-hue'))).toEqual(['3', '10']);
  });

  it('a narrow list writes the values of the columns under the main value in one line', async () => {
    const lines = (await cards(recorded(...RECORD))).map(
      (card) => card.querySelector('.under')?.textContent,
    );
    expect(lines).toEqual(['on', 'off · off with Password and every method that needs it']);
  });

  it('a narrow list keeps the tags on the line of the main value and the line under both', async () => {
    const [first] = await cards(recorded(...RECORD));
    const line = first?.querySelector('.dressed__line');
    expect(line?.querySelector('.dressed__name')?.textContent?.trim()).toBe('Password');
    expect(line?.querySelector('[data-beside="icon"]')).not.toBeNull();
    expect(line?.querySelector('.under')).toBeNull();
    expect(first?.querySelector('.dressed__stack > .under')).not.toBeNull();
  });

  it('a column under the main value needs no tag beside it', async () => {
    const under: Column = { key: 'state', type: 'text', under: true };
    const lines = (await cards(recorded(under))).map(
      (card) => card.querySelector('.under')?.textContent,
    );
    expect(lines).toEqual(['on', 'off']);
  });

  it('an empty value of a tag column draws no tag beside the main value', async () => {
    const tag: Column = { key: 'lastSignIn', type: 'tag', beside: true };
    const tags = (await cards(recorded(tag))).map(
      (card) => card.querySelector('[data-beside="lastSignIn"]')?.textContent ?? null,
    );
    expect(tags).toEqual(['2026-12-25T09:49:00Z', null]);
  });

  it('a wide list writes nothing beside or under the main value', async () => {
    const element: HTMLElement = (await render(recorded(...RECORD))).nativeElement;
    expect(cell(element, 0, 'name').textContent?.trim()).toBe('Password');
    expect(element.querySelector('.tag_beside, .under')).toBeNull();
  });

  it('a tag column beside the main value keeps the state line of a collapsed card', async () => {
    const tag: Column = { key: 'icon', type: 'tag', beside: true };
    expect(await cardStates(stated({}, tag))).toEqual(['on', 'off']);
  });

  it('a cell with a word for an empty value never carries a dash beside it', async () => {
    const element: HTMLElement = (await render(WORDED)).nativeElement;
    for (const key of ['lastSignIn', 'kind']) {
      expect(cell(element, 1, key).querySelector('.empty')?.textContent).toBe('Never');
      expect(cell(element, 1, key).querySelector('.blank')).toBeNull();
    }
  });

  it('a wrapped text beside an icon is split into words like any wrapped text', async () => {
    const element: HTMLElement = (await render(WORDED, null, true)).nativeElement;
    const words = element.querySelectorAll('.card__primary .dressed .wrapped .words .word');
    expect([...words].map((word) => word.textContent)).toEqual(['Password', 'Facebook']);
  });

  it('an empty wrapped cell holds an empty element for the dash', async () => {
    const element: HTMLElement = (await render(WORDED)).nativeElement;
    expect(cell(element, 1, 'value').querySelector('.words')?.textContent).toBe('');
  });

  it('a compact list shows the word of a column and a dash only where there is no word', async () => {
    const element: HTMLElement = (await render(WORDED, 5)).nativeElement;
    const row = element.querySelectorAll('keel-compact-table tbody tr')[1];
    const shown = (key: string) => row?.querySelector(`[data-column="${key}"]`);
    expect(shown('lastSignIn')?.querySelector('.empty')?.textContent).toBe('Never');
    expect(shown('lastSignIn')?.querySelector('.blank')).toBeNull();
    expect(shown('value')?.querySelector('[data-column="kind"].empty')?.textContent).toBe('Never');
    expect(shown('value')?.querySelector('.blank')).toBeNull();
  });

  it('a compact list shows the word of an empty tag whether it stands alone or beside a text', async () => {
    const element: HTMLElement = (await render(TAGGED, 5)).nativeElement;
    const row = element.querySelectorAll('keel-compact-table tbody tr')[1];
    const shown = (key: string) => row?.querySelector(`[data-column="${key}"]`);
    expect(shown('kind')?.querySelector('.empty')?.textContent).toBe('Never');
    expect(shown('kind')?.querySelector('.blank')).toBeNull();
    expect(shown('group')?.querySelector('.blank')?.textContent).toBe('—');
    expect(shown('value')?.querySelector('[data-column="origin"].empty')?.textContent).toBe(
      'Never',
    );
    expect(shown('value')?.querySelector('.blank')).toBeNull();
    expect(shown('spare')?.querySelector('.blank')?.textContent).toBe('—');
  });

  it('an open card of a narrow screen reads the word of a column without a dash', async () => {
    const fixture = await render(WORDED, null, true);
    const element: HTMLElement = fixture.nativeElement;
    element.querySelectorAll<HTMLButtonElement>('.card__chevron')[1]?.click();
    await settle(fixture);
    const rows = [...element.querySelectorAll('.card_open .card__row')];
    for (const key of ['lastSignIn', 'kind']) {
      const found = rows.find((row) =>
        row.querySelector('.card__label')?.textContent?.endsWith(`.${key}`),
      );
      expect(found?.querySelector('.empty')?.textContent).toBe('Never');
      expect(found?.querySelector('.blank')).toBeNull();
    }
  });

  const nesting: Descriptor = {
    ...METHODS,
    ui: {
      title: 'auth.method.list.title',
      columns: [
        { key: 'name', type: 'text', primary: true, icon_from: 'icon', nested_from: 'builtin' },
      ],
    },
  };

  it('a nested row is indented without its icon and the rows around it stand out', async () => {
    const element: HTMLElement = (await render(nesting)).nativeElement;
    const nested = cell(element, 0, 'name');
    expect(nested.querySelector('.dressed_nested')?.textContent?.trim()).toBe('Password');
    expect(iconOf(nested)).toBeNull();
    const parent = cell(element, 1, 'name');
    expect(parent.querySelector('.dressed_parent')?.textContent?.trim()).toBe('Facebook');
    expect(iconOf(parent)).toBe('facebook');
  });

  it('a page without nested rows leaves the main column as it was', async () => {
    const flat: Descriptor = {
      ...METHODS,
      ui: {
        title: 'auth.method.list.title',
        columns: [{ key: 'name', type: 'text', primary: true, nested_from: 'absent' }],
      },
    };
    const element: HTMLElement = (await render(flat)).nativeElement;
    expect(element.querySelector('.dressed')).not.toBeNull();
    expect(element.querySelector('.dressed_nested, .dressed_parent')).toBeNull();
  });

  it('the indent of a nested row is part of the width its text needs', () => {
    const scope = { messages: MESSAGES, zone: 'UTC', locale: 'en', choices: () => null };
    const column: Column = { key: 'name', type: 'text', primary: true, nested_from: 'program' };
    const descriptor: Descriptor = { ...METHODS, ui: { title: 't', columns: [column] } };
    const width = (program: boolean) =>
      needsOf(descriptor, scope, [{ name: 'PostgreSQL', program }])['name'] as number;
    expect(Math.abs(width(true) - width(false) - 48)).toBeLessThanOrEqual(1);
  });

  it('a list without the new attributes has no icons and leaves an empty value blank', async () => {
    const plain: Descriptor = {
      ...METHODS,
      ui: {
        title: 'auth.method.list.title',
        columns: [
          { key: 'name', type: 'text', primary: true },
          { key: 'lastSignIn', type: 'datetime' },
        ],
      },
    };
    const element: HTMLElement = (await render(plain)).nativeElement;
    expect(element.querySelector('keel-method-icon')).toBeNull();
    expect(element.querySelector('.dressed, .empty')).toBeNull();
    expect(cell(element, 1, 'lastSignIn').textContent?.trim()).toBe('');
  });
});
