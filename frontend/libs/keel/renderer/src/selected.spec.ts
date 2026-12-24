import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { Location } from '@angular/common';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter, withComponentInputBinding } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Action, Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelListComponent, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { EMPTY } from 'rxjs';
import { ADDRESS_KEYS, selectionTarget } from './selected';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const ZONES = load<Descriptor>('descriptor-dns-zone-list.json');
const BOOT = load<Boot>('boot.json');

const TAKE: Action = {
  id: 'take',
  role: 'button',
  screen: 'dns.zone.take',
  params: { names: '$selected' },
};

const LIST: Descriptor = {
  ...ZONES,
  ui: { ...ZONES.ui!, actions: [TAKE], row_actions: [], empty: null },
};

const FORM: Descriptor = {
  ...ZONES,
  name: 'dns.zone.take',
  kind: 'form',
  mode: 'write',
  key: null,
  params: {
    type: 'object',
    required: ['names'],
    properties: { names: { type: 'array', items: { type: 'string' }, minItems: 1 } },
  },
  ui: { title: 'dns.zone.take.title' },
};

const MESSAGES = {
  dns: {
    zone: {
      names: 'Names',
      list: { title: 'Zones' },
      take: { title: 'Take over zones' },
      action: { take: 'Take over', unassigned: 'Unassigned' },
    },
  },
  keel: {
    action: { save: 'Save', back: 'Back', done: 'Done: {action}' },
    screen: { nothingSelected: 'Nothing is selected' },
  },
};

const ROWS = [
  { id: 'z1', name: 'a.org' },
  { id: 'z2', name: 'b.org' },
];

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

function refused(): Envelope {
  return { ok: false, error: { code: 'forbidden', key: 'keel.error.forbidden' } };
}

function client(list: Descriptor = LIST, form: Descriptor = FORM): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [list, form],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      'dns.zone.list': ok({ data: ROWS, total: ROWS.length, totals: null }),
      'keel.account.options': ok({ data: [], more: false }),
      'dns.zone.take': ok({}),
    },
  });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let turn = 0; turn < 3; turn++) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

let leave: () => boolean = () => false;

async function configure(mock: KeelMockClient): Promise<void> {
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter(
        [{ path: 'f/:func', component: KeelScreenComponent }],
        withComponentInputBinding(),
      ),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      {
        provide: KEEL_WORKSPACE,
        useValue: {
          activeId: () => null,
          expectChild: () => undefined,
          retitle: () => undefined,
          leaveChild: () => leave(),
          canLeave: () => true,
          refreshes: EMPTY,
          listState: () => null,
          saveListState: () => undefined,
        },
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
}

async function open(
  mock: KeelMockClient,
  url: string,
): Promise<{ harness: RouterTestingHarness; element: HTMLElement }> {
  await configure(mock);
  const harness = await RouterTestingHarness.create();
  await harness.navigateByUrl(url);
  await settle(harness.fixture);
  return { harness, element: harness.fixture.nativeElement as HTMLElement };
}

async function listOf(mock: KeelMockClient, descriptor: Descriptor = LIST) {
  await configure(mock);
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.detectChanges();
  await settle(fixture);
  return { fixture, element: fixture.nativeElement as HTMLElement };
}

function button(element: HTMLElement, id = 'take'): HTMLButtonElement {
  return element.querySelector<HTMLButtonElement>(`button[data-action="${id}"]`)!;
}

function caption(element: HTMLElement, id = 'take'): string {
  return button(element, id).textContent!.replace(/\s+/g, ' ').trim();
}

function checks(element: HTMLElement): HTMLInputElement[] {
  return [...element.querySelectorAll<HTMLInputElement>('.body .row .cell_check input')];
}

function chips(element: HTMLElement): string[] {
  return [...element.querySelectorAll('phx-tags-field phx-chip')].map((chip) =>
    chip.textContent!.trim(),
  );
}

function sent(mock: KeelMockClient, func: string): unknown[] {
  return mock.calls.filter((call) => call.func === func).map((call) => call.params);
}

const MARKED = '/f/dns.zone.take?$selected=names';

describe('the selected rows of a list', () => {
  beforeEach(() => (leave = () => false));
  afterEach(() => TestBed.resetTestingModule());

  it('keeps the button of the toolbar off with nothing selected and numbers it with some and all', async () => {
    const { fixture, element } = await listOf(client());
    expect(checks(element)).toHaveLength(2);
    expect(button(element).disabled).toBe(true);
    expect(button(element).classList).toContain('primary');
    expect(caption(element)).toBe('Take over');
    checks(element)[0].click();
    await settle(fixture);
    expect(button(element).disabled).toBe(false);
    expect(caption(element)).toBe('Take over 1');
    checks(element)[1].click();
    await settle(fixture);
    expect(caption(element)).toBe('Take over 2');
  });

  it('carries a few keys in the address, shows them read-only, submits them and leaves the list empty', async () => {
    const mock = client();
    const { harness, element } = await open(mock, '/f/dns.zone.list');
    leave = () => {
      void TestBed.inject(Router).navigateByUrl('/f/dns.zone.list');
      return true;
    };
    checks(element)[0].click();
    checks(element)[1].click();
    await settle(harness.fixture);
    button(element).click();
    await settle(harness.fixture);
    const location = TestBed.inject(Location);
    expect(decodeURIComponent(location.path())).toContain('names=["z1","z2"]');
    expect(chips(element)).toEqual(['z1', 'z2']);
    expect(element.querySelector('phx-tags-field button')).toBeNull();
    expect(element.querySelector<HTMLInputElement>('phx-tags-field input')!.disabled).toBe(true);
    element.querySelector<HTMLButtonElement>('button.save')!.click();
    await settle(harness.fixture);
    expect(sent(mock, 'dns.zone.take')).toEqual([{ names: ['z1', 'z2'] }]);
    expect(checks(element).map((box) => box.checked)).toEqual([false, false]);
    expect(button(element).disabled).toBe(true);
  });

  it('hands more keys than the address holds to the form in the state of the navigation', async () => {
    const keys = Array.from({ length: ADDRESS_KEYS + 1 }, (_, index) => `z${index}`);
    const mock = client().answer(
      'dns.zone.list',
      ok({ data: keys.map((id) => ({ id, name: id })), total: keys.length, totals: null }),
    );
    const { harness, element } = await open(mock, '/f/dns.zone.list');
    element.querySelector<HTMLInputElement>('.cell_check input')!.click();
    await settle(harness.fixture);
    expect(caption(element)).toBe(`Take over ${keys.length}`);
    button(element).click();
    await settle(harness.fixture);
    expect(decodeURIComponent(TestBed.inject(Location).path())).toBe(MARKED);
    expect(chips(element)).toEqual(keys);
  });

  it('reads the keys from the state of the navigation when the address has none', async () => {
    const mock = client();
    await configure(mock);
    const harness = await RouterTestingHarness.create();
    await TestBed.inject(Router).navigateByUrl(MARKED, {
      state: { keelSelected: { screen: 'dns.zone.take', keys: ['one', 'two'] } },
    });
    await settle(harness.fixture);
    const element = harness.fixture.nativeElement as HTMLElement;
    expect(chips(element)).toEqual(['one', 'two']);
    element.querySelector<HTMLButtonElement>('button.save')!.click();
    await settle(harness.fixture);
    expect(sent(mock, 'dns.zone.take')).toEqual([{ names: ['one', 'two'] }]);
  });

  it.each([
    ['without keys', MARKED],
    ['with a broken value', `${MARKED}&names=z1`],
    ['with an empty array', `${MARKED}&names=%5B%5D`],
    ['with keys that are no strings', `${MARKED}&names=%5B1%5D`],
  ])('says that nothing is selected %s', async (_, url) => {
    const mock = client();
    const { element } = await open(mock, url);
    expect(element.querySelector('phx-banner')!.textContent).toContain('Nothing is selected');
    expect(element.querySelector('keel-form')).toBeNull();
    expect(element.querySelector('button.back')).not.toBeNull();
    expect(mock.calls).toEqual([]);
  });

  const TITLED: Descriptor = {
    ...FORM,
    params: {
      type: 'object',
      properties: {
        names: { type: 'array', items: { type: 'string' } },
        title: { type: 'string' },
      },
    },
  };
  const KEYED: Descriptor = {
    ...FORM,
    key: 'names',
    params: {
      type: 'object',
      properties: { names: { type: 'array', items: { type: 'string' } } },
    },
  };
  const Z9 = '%5B%22z9%22%5D';

  it.each([
    ['a field of another type', TITLED, `$selected=title&title=${Z9}`],
    ['a field the form does not declare', TITLED, `$selected=other&other=${Z9}`],
    ['one good field beside a bad one', TITLED, `$selected=names&$selected=title&names=${Z9}`],
    ['the key of the form', KEYED, `$selected=names&names=${Z9}`],
    [
      'a field on no page of the form',
      { ...TITLED, ui: { ...TITLED.ui!, pages: [{ id: 'main', fields: ['title'] }] } },
      `$selected=names&names=${Z9}`,
    ],
  ])('opens an ordinary form when the address marks %s', async (_, form, query) => {
    const mock = client(LIST, form);
    const { harness, element } = await open(mock, `/f/dns.zone.take?${query}`);
    expect(element.querySelector('phx-banner')).toBeNull();
    expect(element.querySelector('keel-form')).not.toBeNull();
    expect(element.querySelector('input:disabled')).toBeNull();
    expect(chips(element)).toEqual([]);
    element.querySelector<HTMLButtonElement>('button.save')!.click();
    await settle(harness.fixture);
    expect(sent(mock, 'dns.zone.take')).toHaveLength(1);
    expect(JSON.stringify(sent(mock, 'dns.zone.take'))).not.toContain('z9');
  });

  it('gives a screen that is no form none of the marked parameters', async () => {
    const mock = client(LIST, { ...FORM, kind: 'get', mode: 'read' });
    const { element } = await open(mock, `/f/dns.zone.take?$selected=names&names=${Z9}&zone=a`);
    expect(element.querySelector('phx-banner.unselected')).toBeNull();
    expect(sent(mock, 'dns.zone.take')).toEqual([{ zone: 'a' }]);
  });

  it('puts at most a hundred keys and a bounded length into the address', () => {
    const keys = Array.from({ length: ADDRESS_KEYS }, (_, index) => `k${index}`);
    const fitting = selectionTarget('m.r.take', { zone: 'a' }, ['names'], keys);
    expect(fitting.state).toBeUndefined();
    expect(fitting.params).toEqual({
      zone: 'a',
      $selected: ['names'],
      names: JSON.stringify(keys),
    });
    for (const many of [[...keys, 'one-more'], ['x'.repeat(8000)]]) {
      expect(selectionTarget('m.r.take', { names: '$selected' }, ['names'], many)).toEqual({
        screen: 'm.r.take',
        params: { $selected: ['names'] },
        state: { keelSelected: { screen: 'm.r.take', keys: many } },
      });
    }
  });
});

describe('the number on a button', () => {
  afterEach(() => TestBed.resetTestingModule());

  const counted: Descriptor = {
    ...LIST,
    ui: {
      ...LIST.ui!,
      actions: [
        { id: 'unassigned', role: 'button', screen: 'dns.zone.take', count_from: 'dns.zone.count' },
      ],
    },
  };

  it.each([
    ['a count', ok({ count: 18 }), 'Unassigned 18'],
    ['zero', ok({ count: 0 }), 'Unassigned 0'],
    ['null', ok({ count: null }), 'Unassigned'],
    ['a refused call', refused(), 'Unassigned'],
  ])('shows %s', async (_, answer, expected) => {
    const mock = client(counted).answer('dns.zone.count', answer);
    const { element } = await listOf(mock, counted);
    expect(caption(element, 'unassigned')).toBe(expected);
    expect(sent(mock, 'dns.zone.count')).toEqual([{}]);
  });

  it('is read once for the screen and again when the list refreshes', async () => {
    const mock = client(counted).answer('dns.zone.count', ok({ count: 2 }));
    const { fixture, element } = await listOf(mock, counted);
    fixture.componentInstance.clearSelection();
    await settle(fixture);
    expect(sent(mock, 'dns.zone.count')).toHaveLength(1);
    mock.answer('dns.zone.count', ok({ count: 1 }));
    fixture.componentInstance.refresh();
    await settle(fixture);
    expect(sent(mock, 'dns.zone.count')).toHaveLength(2);
    expect(caption(element, 'unassigned')).toBe('Unassigned 1');
  });
});
