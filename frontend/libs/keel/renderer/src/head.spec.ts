import { BreakpointObserver } from '@angular/cdk/layout';
import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, BootMenuGroup, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelListComponent, PATH_HIDDEN_QUERY, pathKeyOf } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons, type PhxColumn } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { of } from 'rxjs';
import type { Row } from './action/runner';
import { valueOf, widthsOf } from './list/order';
import { roomyColumns } from './list/widths';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;
const FUNC = 'demo.pod.list';
const GET = 'settings.pref.get';
const SET = 'settings.pref.set';
const SAVE_WAIT = 450;

const MENU: BootMenuGroup[] = [
  {
    id: 'demo',
    label: 'demo.menu.demo',
    icon: 'boxes',
    items: [
      { path: 'demo/top', label: 'demo.menu.top', func: 'demo.top.list' },
      {
        path: 'demo/cluster',
        label: 'demo.menu.cluster',
        func: FUNC,
        own_menu: true,
        children: [
          { path: 'demo/cluster/nodes', label: 'demo.menu.nodes', func: 'demo.node.list' },
          {
            path: 'demo/cluster/workloads',
            label: 'demo.menu.workloads',
            func: FUNC,
            children: [
              { path: 'demo/cluster/workloads/pods', label: 'demo.menu.pods', func: FUNC },
            ],
          },
        ],
      },
    ],
  },
];

const LIST: Descriptor = {
  keel: 1,
  name: FUNC,
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  params: true,
  result: true,
  ui: {
    title: 'demo.pod.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'namespace', type: 'text' },
    ],
  },
};

const PREFS: Descriptor[] = [
  { ...LIST, name: GET, module: 'settings', kind: 'get', ui: null },
  { ...LIST, name: SET, module: 'settings', kind: 'form', mode: 'write', ui: null },
];

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 2; round += 1) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
    TestBed.inject(ApplicationRef).tick();
  }
}

async function render(total = 1234, pref: unknown = null, phone = false) {
  const mock = new KeelMockClient({
    boot: { ...BOOT, menu: MENU },
    descriptors: [LIST, ...PREFS],
    catalogue: {
      lang: 'en',
      messages: {
        demo: {
          menu: { workloads: 'Workloads', pods: 'Pods' },
          pod: { list: { title: 'Pods' } },
        },
      },
    },
    answers: {
      [FUNC]: ok({
        data: total === 0 ? [] : [{ id: 'a', name: 'web-0', namespace: 'shop' }],
        total,
      }),
      [GET]: ok({ key: `columns.${FUNC}`, value: pref }),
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
      {
        provide: BreakpointObserver,
        useValue: {
          observe: (query: string) =>
            of({ matches: phone && query === PATH_HIDDEN_QUERY, breakpoints: {} }),
          isMatched: () => false,
        },
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', LIST);
  fixture.detectChanges();
  await settle(fixture);
  const element = fixture.nativeElement as HTMLElement;
  const heading = () => element.querySelector('phx-page-header h1')?.textContent?.trim();
  const count = () => element.querySelector('phx-page-header .count')?.textContent?.trim() ?? null;
  const stored = () => mock.callsOf(SET).map((call) => (call.params as { value: unknown }).value);
  return { fixture, list: fixture.componentInstance, heading, count, stored };
}

afterEach(() => TestBed.resetTestingModule());

describe('the path before a heading', () => {
  it('names the branch above a screen and nothing for a first level one', () => {
    expect(pathKeyOf(MENU, FUNC)).toBe('demo.menu.workloads');
    expect(pathKeyOf(MENU, 'demo.node.list')).toBeNull();
    expect(pathKeyOf(MENU, 'demo.top.list')).toBeNull();
    expect(pathKeyOf(MENU, 'demo.pod.get')).toBeNull();
  });

  it('stands before the title of a list and not on a phone', async () => {
    const wide = await render();
    expect(wide.heading()).toContain('Workloads ›');
    expect(wide.heading()).toContain('Pods');
    TestBed.resetTestingModule();

    const phone = await render(1234, null, true);
    expect(phone.heading()).toBe('Pods');
  });
});

describe('the number of rows beside a heading', () => {
  it('is the total of the query and is left out when there are no rows', async () => {
    const full = await render();
    expect(full.count()).toBe('1,234');
    TestBed.resetTestingModule();

    const empty = await render(0);
    expect(empty.count()).toBeNull();
  });
});

describe('the widths of the columns', () => {
  it('are read with the other choices, stored once after a drag and forgotten with them', async () => {
    const { fixture, list, stored } = await render(1, { widths: ['name:300'] });
    expect(list.widths()).toEqual({ name: 300 });

    list['resizeColumns']({ name: 320 });
    list['resizeColumns']({ name: 340 });
    await new Promise((done) => setTimeout(done, SAVE_WAIT));
    expect(stored()).toEqual([{ widths: ['name:340'] }]);

    list['hideColumns'](null);
    await settle(fixture);
    expect(list.widths()).toEqual({});
    expect(stored().at(-1)).toEqual({});
  });

  it('are taken only as whole numbers of pixels and written as the preference holds them', () => {
    expect(widthsOf({ widths: ['a:120', 'b:-1', 'c:1.5', 'd:999999', 'e', ':7'] })).toEqual({
      a: 120,
    });
    expect(widthsOf({ widths: [1] })).toEqual({});
    expect(valueOf({ order: null, hidden: null, widths: { a: 120.4 } })).toEqual({
      widths: ['a:120'],
    });
  });

  it('leave a long name whole only while there is room to the right', () => {
    const columns: PhxColumn<Row>[] = [
      {
        key: 'name',
        label: 'Name',
        primary: true,
        width: 'minmax(218px, 2fr)',
        minWidth: 218,
      },
      { key: 'age', label: 'Age', width: 100, minWidth: 100 },
    ];
    const texts = { name: { length: 30, beside: 0 } };
    const widthOfName = (room: number, widths: Record<string, number> = {}) =>
      roomyColumns(columns, [], texts, widths, room)[0]?.width;

    expect(widthOfName(1000)).toBe('minmax(266px, 2fr)');
    expect(widthOfName(338)).toBe('minmax(238px, 2fr)');
    expect(widthOfName(318)).toBe('minmax(218px, 2fr)');
    expect(widthOfName(400, { age: 200 })).toBe('minmax(218px, 2fr)');
  });
});
