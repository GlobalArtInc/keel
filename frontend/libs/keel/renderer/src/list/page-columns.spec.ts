import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope, PageColumns } from '@globalart/keel/meta';
import { KeelListComponent } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const FIXTURES = resolve(__dirname, '../../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;
const FUNC = 'demo.custom.list';
const GET = 'settings.pref.get';
const SET = 'settings.pref.set';
const HOSTILE = `<img src=x onerror="alert(1)">${'x'.repeat(200)}`;

const CUSTOM: Descriptor = {
  keel: 1,
  name: FUNC,
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  params: true,
  result: true,
  ui: {
    title: 'demo.custom.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'namespace', type: 'text' },
      { key: 'createdAt', type: 'datetime' },
    ],
  },
};

const PREFS: Descriptor[] = [
  { ...CUSTOM, name: GET, module: 'settings', kind: 'get', ui: null },
  { ...CUSTOM, name: SET, module: 'settings', kind: 'form', mode: 'write', ui: null },
];

const COLUMNS: PageColumns = {
  before: 'createdAt',
  items: [
    { key: 'c0', label: 'Ready', type: 'boolean', hidden: false },
    { key: 'c1', label: HOSTILE, type: 'text', hidden: false },
    { key: 'c2', label: 'Renewals', type: 'number', hidden: true },
  ],
};

const ROWS = [
  {
    id: 'a',
    name: 'web-tls',
    namespace: 'shop',
    createdAt: '2026-12-01T10:00:00Z',
    c0: true,
    c1: 'letsencrypt',
    c2: 3,
  },
];

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req' } };
}

function page(columns: PageColumns): Envelope {
  return ok({ data: ROWS, total: ROWS.length, columns });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 2; round += 1) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
    TestBed.inject(ApplicationRef).tick();
  }
}

async function render(columns: PageColumns = COLUMNS) {
  const mock = new KeelMockClient({
    boot: BOOT,
    descriptors: [CUSTOM, ...PREFS],
    catalogue: { lang: 'en', messages: {} },
    answers: {
      [FUNC]: page(columns),
      [GET]: ok({ key: `columns.${FUNC}`, value: null }),
      [SET]: ok({ key: `columns.${FUNC}` }),
    },
  });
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
  fixture.componentRef.setInput('descriptor', CUSTOM);
  fixture.detectChanges();
  await settle(fixture);
  const element = fixture.nativeElement as HTMLElement;
  const headers = () =>
    [...element.querySelectorAll<HTMLElement>('[role="columnheader"][data-column]')].map(
      (header) => header.dataset['column'] ?? '',
    );
  const stored = () => mock.callsOf(SET).map((call) => (call.params as { value: unknown }).value);
  return { fixture, element, list: fixture.componentInstance, mock, headers, stored };
}

afterEach(() => TestBed.resetTestingModule());

describe('the columns a page brings', () => {
  it('stand before the named column, one off, with their labels as bounded text', async () => {
    const { element, list, headers } = await render();

    expect(headers()).toEqual(['name', 'namespace', 'c0', 'c1', 'createdAt']);
    expect(list.visibleColumns()).toEqual(['name', 'namespace', 'createdAt']);
    expect(element.querySelector('[role="columnheader"][data-column="c1"]')?.textContent).toContain(
      HOSTILE,
    );
    expect(element.querySelector('img')).toBeNull();
    expect(list.columns().find((column) => column.key === 'c1')?.minWidth).toBe(240);
    expect(list.sortFields()).toEqual([]);
  });

  it('stand at the end when the named column is not there', async () => {
    const { headers } = await render({ ...COLUMNS, before: 'nothing' });

    expect(headers()).toEqual(['name', 'namespace', 'createdAt', 'c0', 'c1']);
  });

  it('are switched on without being stored, and the stored choice names static columns only', async () => {
    const { fixture, list, headers, stored } = await render();

    list['hideColumns']([]);
    await settle(fixture);
    expect(headers()).toEqual(['name', 'namespace', 'c0', 'c1', 'c2', 'createdAt']);
    expect(list.visibleColumns()).toEqual(['name', 'namespace', 'createdAt']);
    expect(stored()).toEqual([]);

    list['hideColumns'](['namespace', 'c0']);
    await settle(fixture);
    expect(headers()).toEqual(['name', 'c1', 'c2', 'createdAt']);
    expect(stored()).toEqual([{ hidden: ['namespace'] }]);
  });

  it('move among the static ones without their places being stored', async () => {
    const { fixture, list, headers, stored } = await render();

    list['reorder'](['name', 'c1', 'namespace', 'c0', 'createdAt']);
    await settle(fixture);
    expect(headers()).toEqual(['name', 'c1', 'namespace', 'c0', 'createdAt']);
    expect(stored()).toEqual([]);

    list['reorder'](['namespace', 'name', 'c1', 'c0', 'createdAt']);
    await settle(fixture);
    expect(headers()).toEqual(['namespace', 'name', 'c1', 'c0', 'createdAt']);
    expect(stored()).toEqual([{ order: ['namespace', 'name', 'createdAt'] }]);
  });

  it('are asked for anew, without the old choice, when the screen is given other params', async () => {
    const { fixture, list, mock, headers } = await render();
    list['hideColumns']([]);
    await settle(fixture);
    expect(headers()).toContain('c2');

    fixture.componentRef.setInput('params', { kind: 'issuers' });
    await settle(fixture);

    expect(mock.callsOf(FUNC).at(-1)?.params).toMatchObject({ scope: { kind: 'issuers' } });
    expect(headers()).toEqual(['name', 'namespace', 'c0', 'c1', 'createdAt']);
  });

  it('keep the choice over a poll and drop it when another set arrives', async () => {
    const { fixture, list, mock, headers } = await render();
    list['hideColumns']([]);
    await settle(fixture);

    list.refresh();
    await settle(fixture);
    expect(headers()).toContain('c2');

    mock.answer(
      FUNC,
      page({
        before: 'createdAt',
        items: [{ key: 'c0', label: 'Issuer', type: 'text', hidden: true }],
      }),
    );
    list.refresh();
    await settle(fixture);
    expect(headers()).toEqual(['name', 'namespace', 'createdAt']);
  });
});
