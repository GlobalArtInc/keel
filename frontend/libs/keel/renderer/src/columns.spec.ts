import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Column, Descriptor, Envelope, Messages } from '@globalart/keel/meta';
import {
  KeelListComponent,
  PREF_GET,
  PREF_SET,
  cellEditOf,
  columnsKeyOf,
  needsOf,
  orderOf,
  reordered,
  toColumn,
  wrapsOf,
  type Row,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const MESSAGE_CASES = resolve(
  __dirname,
  '../../../../../crates/kernel/src/export/message-cases.json',
);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const LIST = load<Descriptor>('descriptor-dns-zone-list.json');
const BOOT = load<Boot>('boot.json');
const PREFS: Descriptor[] = [PREF_GET, PREF_SET].map((name) => ({
  ...LIST,
  name,
  module: 'settings',
  kind: name === PREF_GET ? 'get' : 'form',
  mode: name === PREF_GET ? 'read' : 'write',
  key: null,
  ui: null,
}));

const ZONES: Row[] = [
  { id: 'z1', name: 'a.org', records: 3, status: 'active', dnssec: true, account: 'acme' },
];

const MESSAGES = {
  dns: {
    zone: {
      list: { title: 'Zones' },
      column: { name: 'Name', records: 'Records', status: 'Status', dnssec: 'DNSSEC' },
      status: { active: 'Active', suspended: 'Suspended' },
      action: { create: 'New zone', export: 'Export' },
    },
  },
  keel: { error: { request: '{message} (request {id})' } },
  phx: { ok: 'OK', cancel: 'Cancel' },
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

function withStatusEdit(descriptor: Descriptor): Descriptor {
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  return {
    ...descriptor,
    ui: {
      ...ui,
      columns: (ui.columns ?? []).map((column) =>
        column.key === 'status' ? { ...column, edit: { function: 'dns.zone.update' } } : column,
      ),
    },
  };
}

function client(descriptors: Descriptor[]): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      'dns.zone.list': ok({ data: ZONES, total: ZONES.length }),
      'keel.account.options': ok({ data: [], more: false }),
    },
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
  descriptor: Descriptor,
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
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function headers(element: HTMLElement): string[] {
  return [...element.querySelectorAll<HTMLElement>('[role="columnheader"][data-column]')].map(
    (header) => header.dataset['column'] ?? '',
  );
}

function must<T>(value: T | null | undefined, what: string): T {
  if (value === null || value === undefined) {
    throw new Error(`no ${what}`);
  }
  return value;
}

describe('column order and cell edit', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => TestBed.inject(PhxToastService).closeAll());

  it('the column order comes from columns.<function> and a reorder writes it back', async () => {
    const mock = client([LIST, ...PREFS])
      .answer(
        PREF_GET,
        ok({ key: columnsKeyOf('dns.zone.list'), value: { order: ['status', 'name', 'gone'] } }),
      )
      .answer(
        PREF_SET,
        ok({ key: columnsKeyOf('dns.zone.list'), value: { order: ['name', 'status'] } }),
      );
    const fixture = await render(mock, LIST);
    const element: HTMLElement = fixture.nativeElement;
    expect(mock.callsOf(PREF_GET).map((call) => call.params)).toEqual([
      { key: 'columns.dns.zone.list' },
    ]);
    expect(fixture.componentInstance.order()).toEqual(['status', 'name', 'gone']);
    expect(headers(element)).toEqual(['status', 'name']);
    expect(fixture.componentInstance.visibleColumns()).toEqual(['status', 'name']);

    const table = must(element.querySelector('phx-data-table'), 'table');
    const order = table.querySelector('phx-list-table');
    expect(order).not.toBeNull();
    fixture.componentInstance['reorder'](['name', 'status']);
    await settle(fixture);
    expect(headers(element)).toEqual(['name', 'status']);
    expect(mock.callsOf(PREF_SET).map((call) => call.params)).toEqual([
      { key: 'columns.dns.zone.list', value: { order: ['name', 'status'] } },
    ]);
    TestBed.resetTestingModule();

    const bare = client([LIST]);
    const plain = await render(bare, LIST);
    expect(bare.callsOf(PREF_GET)).toHaveLength(0);
    expect(plain.componentInstance.order()).toBeNull();
    expect(headers(plain.nativeElement as HTMLElement)).toEqual([
      'name',
      'records',
      'status',
      'dnssec',
      'account',
    ]);
    expect(orderOf({ order: ['a', 1] })).toBeNull();
    expect(orderOf('x')).toBeNull();
    expect(reordered(['a', 'b'], ['b', 'c', 'a'])).toEqual(['b', 'a']);
  });

  it('a select column with edit opens the cell editor with its options and posts the function', async () => {
    const descriptor = withStatusEdit(LIST);
    const mock = client([descriptor]).answer(
      'dns.zone.update',
      ok({ id: 'z1', status: 'suspended' }),
    );
    const fixture = await render(mock, descriptor);
    const element: HTMLElement = fixture.nativeElement;
    const status = must(
      (descriptor.ui?.columns ?? []).find((column) => column.key === 'status'),
      'status column',
    );
    expect(cellEditOf(status, 'dns.zone', MESSAGES)).toEqual({
      options: [
        { value: 'active', label: 'Active' },
        { value: 'suspended', label: 'Suspended' },
      ],
    });
    const records: Column = {
      key: 'records',
      type: 'number',
      edit: { function: 'dns.zone.update' },
    };
    expect(cellEditOf(records, 'dns.zone', MESSAGES)).toEqual({});
    const name: Column = { key: 'name', type: 'link', edit: { function: 'dns.zone.update' } };
    expect(cellEditOf(name, 'dns.zone', MESSAGES)).toBeNull();

    const listed = mock.callsOf('dns.zone.list').length;
    must(
      element.querySelector<HTMLButtonElement>('.body .row [data-column="status"] button.edit'),
      'edit button',
    ).click();
    await settle(fixture);
    const popup = must(
      document.querySelector<HTMLElement>('.cdk-overlay-container phx-cell-edit-popup'),
      'cell editor',
    );
    must(popup.querySelector<HTMLElement>('phx-select [role="combobox"]'), 'select').click();
    await settle(fixture);
    const options = [
      ...document.querySelectorAll<HTMLElement>('.cdk-overlay-container [role="option"]'),
    ];
    expect(options.map((option) => option.textContent?.trim())).toEqual(['Active', 'Suspended']);
    must(options[1], 'suspended option').click();
    await settle(fixture);
    must(popup.querySelector<HTMLButtonElement>('button[type="submit"], button.ok'), 'ok').click();
    await settle(fixture);
    await settle(fixture);

    const update = mock.callsOf('dns.zone.update');
    expect(update).toHaveLength(1);
    expect(update[0].params).toEqual({ id: 'z1', status: 'suspended' });
    expect(update[0].options.idempotencyKey).toMatch(UUID);
    expect(mock.callsOf('dns.zone.list')).toHaveLength(listed + 1);
  });
});

describe('the boolean columns with their own words', () => {
  const words = {
    dns: { zone: { column: { open: 'On' }, open: { true: 'Open', false: 'Resolved' } } },
    keel: { value: { true: 'Yes', false: 'No' } },
  };
  const scope = (messages: Messages) => ({
    messages,
    zone: 'UTC',
    locale: 'en',
    choices: () => null,
  });
  const flag: Column = { key: 'open', type: 'boolean' };

  it('show those words as a neutral status and stay an icon without both of them', () => {
    const worded = toColumn(LIST, flag, scope(words));
    expect(worded.type).toBe('status');
    expect(worded.value?.({ open: true })).toEqual({ status: 'default', label: 'Open' });
    expect(worded.value?.({ open: false })).toEqual({ status: 'default', label: 'Resolved' });
    expect(worded.value?.({ open: null })).toEqual({ status: 'none', label: '' });
    expect(worded.minWidth).toBe(Math.ceil(16 + 8 * 8.4 + 24));

    const half = {
      dns: { zone: { column: { open: 'On' }, open: { true: 'Open' } } },
      keel: words.keel,
    };
    const plain = toColumn(LIST, flag, scope(half));
    expect(plain.type).toBe('icon');
    expect(plain.value?.({ open: false })).toMatchObject({ icon: 'minus', label: 'No' });
  });
});

describe('the width of a text column follows its content', () => {
  const columns: Column[] = [
    { key: 'name', type: 'link', primary: true },
    { key: 'result', type: 'text' },
    { key: 'owner', type: 'text', sortable: true },
  ];
  const descriptor: Descriptor = { ...LIST, ui: { ...must(LIST.ui, 'ui'), columns } };
  const scope = {
    messages: { dns: { zone: { column: { name: 'Name', result: 'Result', owner: 'Owner' } } } },
    zone: 'UTC',
    locale: 'en',
    choices: () => null,
  };
  const widthOf = (key: string, rows: Row[]): number | string | undefined => {
    const column = must(
      columns.find((candidate) => candidate.key === key),
      key,
    );
    return toColumn(descriptor, column, { ...scope, needs: needsOf(descriptor, scope, rows) })
      .width;
  };

  it('asks for the longest value of the loaded rows and shares the space in that proportion', () => {
    const rows: Row[] = [{ result: 'ok' }, { result: 'x'.repeat(40) }];
    expect(widthOf('result', rows)).toBe(`minmax(120px, ${Math.ceil(40 * 7.2 + 24)}fr)`);
    expect(widthOf('name', rows)).toBe('minmax(220px, 220fr)');
  });

  it('asks for no more than 480 and for no less than the minimum', () => {
    expect(widthOf('result', [{ result: 'x'.repeat(200) }])).toBe('minmax(120px, 480fr)');
    expect(widthOf('result', [{ result: 'ok' }])).toBe('minmax(120px, 120fr)');
  });

  it('asks for the minimum while there are no rows and keeps the width on the same rows', () => {
    expect(widthOf('result', [])).toBe('minmax(120px, 120fr)');
    const rows: Row[] = [{ result: 'x'.repeat(40) }];
    expect(widthOf('result', rows)).toBe(widthOf('result', [...rows]));
  });

  it('measures a Cyrillic status word not below the width of the font', () => {
    const word = needsOf(descriptor, scope, [{ result: 'Выключен' }])['result'];
    expect(word).toBeGreaterThanOrEqual(Math.ceil(71.1 + 24));
  });

  it('wraps free text and the primary column but not a sortable, filtered, edited or remote one', () => {
    const wraps = (column: Column): boolean => wrapsOf(column);
    expect(wraps({ key: 'result', type: 'text' })).toBe(true);
    expect(wraps({ key: 'name', type: 'text', primary: true, sortable: true })).toBe(true);
    expect(wraps(columns[2])).toBe(false);
    expect(wraps({ key: 'level', type: 'text', filter: { options: ['a'] } })).toBe(false);
    expect(wraps({ key: 'note', type: 'text', edit: { function: 'dns.zone.update' } })).toBe(false);
    expect(wraps({ key: 'owner', type: 'text', filter: { remote: 'keel.account.options' } })).toBe(
      false,
    );
    expect(wraps({ key: 'link', type: 'link' })).toBe(false);
  });
});

describe('a column of messages', () => {
  const columns: Column[] = [{ key: 'error', type: 'text', message: true }];
  const descriptor: Descriptor = { ...LIST, ui: { ...must(LIST.ui, 'ui'), columns } };
  const table = JSON.parse(readFileSync(MESSAGE_CASES, 'utf8')) as {
    messages: Messages;
    cases: { value: string; shown: string }[];
  };
  const scope = {
    messages: table.messages,
    zone: 'UTC',
    locale: 'en',
    choices: () => null,
  };
  const shown = (value: unknown): unknown =>
    toColumn(descriptor, columns[0], scope).value?.({ error: value });

  it('words the values as the cases shared with the export say', () => {
    expect(table.cases.length).toBeGreaterThan(0);
    expect(table.cases.map(({ value }) => ({ value, shown: shown(value) }))).toEqual(table.cases);
  });

  it('leaves an empty cell and a column that is not a message alone', () => {
    expect(shown(null)).toBeNull();
    const plain = toColumn(descriptor, { key: 'error', type: 'text' }, scope);
    expect(plain.value?.({ error: 'host.error.timeout' })).toBe('host.error.timeout');
  });

  it('counts the width from the words', () => {
    const rows: Row[] = [{ error: 'host.error.timeout' }];
    expect(needsOf(descriptor, scope, rows)).toEqual({
      error: Math.ceil('The host did not answer'.length * 7.2 + 24),
    });
  });
});

describe('a column of messages whose words come from a title of the row', () => {
  const column: Column = { key: 'function', type: 'text', message: true, words_from: 'title' };
  const descriptor: Descriptor = { ...LIST, ui: { ...must(LIST.ui, 'ui'), columns: [column] } };
  const messages: Messages = {
    containers: {
      container: { run: { title: 'Action with containers' } },
      task: { restart: 'Restart {name}', move: 'Move {name} to {server}' },
    },
  };
  const scope = { messages, zone: 'UTC', locale: 'en', choices: () => null };
  const shown = (title: unknown): unknown =>
    toColumn(descriptor, column, scope).value?.({ function: 'containers.container.run', title });

  it('words the cell by the title and keeps a name as it is', () => {
    expect(shown({ key: 'containers.task.restart', params: { name: '<i>{x}</i>' } })).toBe(
      'Restart <i>{x}</i>',
    );
  });

  it.each([
    ['no title', undefined],
    ['an empty title', null],
    ['not an object', 'containers.task.restart'],
    ['no key', { params: { name: 'nginx' } }],
    ['no params', { key: 'containers.task.restart' }],
    ['a parameter of another shape', { key: 'containers.task.restart', params: { name: {} } }],
    ['no words for the key', { key: 'containers.task.stop', params: { name: 'nginx' } }],
    ['a place left unfilled', { key: 'containers.task.move', params: { name: 'nginx' } }],
  ])('words the cell by the value with %s', (_case, title) => {
    expect(shown(title)).toBe('Action with containers');
  });
});

describe('a state column whose words come from the row', () => {
  const columns: Column[] = [{ key: 'scope', type: 'status', text_from: 'scope_name' }];
  const descriptor: Descriptor = { ...LIST, ui: { ...must(LIST.ui, 'ui'), columns } };
  const scope = { messages: MESSAGES, zone: 'UTC', locale: 'en', choices: () => null };

  it('gives the column room for its longest word, not for the font average', () => {
    const rows: Row[] = [{ scope_name: 'Namespaced' }];
    expect(needsOf(descriptor, scope, rows)).toEqual({ scope: 16 + 84 + 24 });
  });
});

describe('the width of a column of ages', () => {
  it('is measured by an age and not by the full moment', () => {
    const scope = { messages: MESSAGES, zone: 'UTC', locale: 'en', choices: () => null };
    const moment: Column = { key: 'records', type: 'datetime' };
    const full = toColumn(LIST, moment, scope).minWidth ?? 0;
    const age = toColumn(LIST, { ...moment, relative: true }, scope).minWidth ?? 0;
    expect(age).toBeLessThan(full);
  });
});
