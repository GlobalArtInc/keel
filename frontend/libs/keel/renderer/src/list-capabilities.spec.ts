import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { Boot, Column, Descriptor, Envelope, Expr } from '@globalart/keel/meta';
import {
  KeelListComponent,
  NEUTRAL_SLOT,
  TAG_CONTRAST,
  TAG_MIN_WIDTH,
  TAG_SLOTS,
  TAG_TOKENS,
  linkOf,
  tagSlotOf,
  toColumn,
  type Oklch,
  type Row,
} from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { PhxTabsService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const BASE = load<Descriptor>('descriptor-dns-zone-list.json');
const BOOT = load<Boot>('boot.json');

const HUES = { A: 1, NS: 6, CAA: 8 };

const LINKED: Column = {
  key: 'name',
  type: 'link',
  primary: true,
  to: { screen: 'dns.zone.edit', params: { id: '$id' } },
  links: [
    {
      when: { eq: ['received', true] },
      screen: 'dns.replica.records',
      params: { id: '$id' },
    },
    { when: { eq: ['held', true] } },
  ],
};

const TAGGED: Column = { key: 'kind', type: 'tag', hues: HUES };

function capable(): Descriptor {
  const ui = BASE.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const columns = (ui.columns ?? []).filter((column) => column.key === 'status');
  return {
    ...BASE,
    ui: {
      ...ui,
      columns: [LINKED, TAGGED, ...columns],
      fixed_if: { eq: ['received', true] },
    },
  };
}

function withoutDefault(): Descriptor {
  const descriptor = capable();
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const actions = (ui.actions ?? []).map((action) => ({ ...action, default: false }));
  return { ...descriptor, ui: { ...ui, actions } };
}

function linkedByObject(): Descriptor {
  const descriptor = withoutDefault();
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const params = { id: '$object', cluster: '$screen.params.cluster' };
  const name: Column = { ...LINKED, links: [], to: { screen: 'dns.zone.edit', params } };
  return { ...descriptor, ui: { ...ui, columns: [name, TAGGED] } };
}

function fixedOnHeld(): Descriptor {
  const descriptor = capable();
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  return { ...descriptor, ui: { ...ui, fixed_if: { eq: ['held', true] } } };
}

function withRowOnlySuspend(): Descriptor {
  const descriptor = capable();
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const actions = (ui.actions ?? []).map((action) =>
    action.id === 'suspend' ? { ...action, row_only: true, hidden_if: null } : action,
  );
  return { ...descriptor, ui: { ...ui, actions } };
}

function withoutActionsOnHeld(): Descriptor {
  const descriptor = capable();
  const ui = descriptor.ui;
  if (!ui) {
    throw new Error('the descriptor has no ui');
  }
  const held: Expr = { eq: ['held', true] };
  const actions = (ui.actions ?? []).map((action) => ({ ...action, hidden_if: held }));
  return { ...descriptor, ui: { ...ui, actions, fixed_if: null } };
}

const ROWS: Row[] = [
  { id: 'z1', name: 'a.org', kind: 'A', status: 'active', received: false, held: false },
  { id: 'z2', name: 'b.org', kind: 'NS', status: 'active', received: true, held: false },
  { id: 'z3', name: 'c.org', kind: 'TLSA', status: 'active', received: false, held: true },
];

function page(extra: Record<string, unknown> = {}, rows: readonly Row[] = ROWS): Envelope {
  return {
    ok: true,
    data: { data: rows, total: rows.length, totals: null, ...extra },
    meta: { requestId: 'r' },
  };
}

const MESSAGES = {
  dns: {
    zone: {
      list: { title: 'Zones', column: {} },
      restart: 'Restart {name}',
      empty: 'No zones yet',
      column: { name: 'Name', kind: 'Type', status: 'Status' },
      status: { active: 'Active' },
      action: {
        create: 'New zone',
        edit: 'Edit',
        records: 'Records',
        suspend: 'Suspend',
        delete: 'Delete',
        export: 'Export',
      },
    },
  },
  keel: {
    action: { create: 'New', delete: 'Delete', refresh: 'Refresh', export: 'Export' },
    list: { copyLink: 'Copy link', linkCopied: 'Link copied', linkFailed: 'Failed' },
    value: { true: 'Yes', false: 'No' },
  },
};

async function render(
  answer: Envelope,
  descriptor: Descriptor = capable(),
  params: Record<string, unknown> = {},
): Promise<ComponentFixture<KeelListComponent>> {
  const mock = new KeelMockClient({
    boot: BOOT,
    descriptors: [descriptor],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'dns.zone.list': answer },
  });
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([{ path: 'f/:func', children: [] }]),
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
  fixture.componentRef.setInput('params', params);
  fixture.detectChanges();
  await settle(fixture);
  return fixture;
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

function rowsOf(element: HTMLElement): HTMLElement[] {
  return [...element.querySelectorAll<HTMLElement>('.body .row')];
}

function openRow(row: HTMLElement): void {
  row.click();
  row.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
}

function must<T extends Element>(node: T | null | undefined, what: string): T {
  if (node === null || node === undefined) {
    throw new Error(`no ${what}`);
  }
  return node;
}

function linear(color: Oklch): [number, number, number] {
  const hue = (color.h * Math.PI) / 180;
  const a = color.c * Math.cos(hue);
  const b = color.c * Math.sin(hue);
  const l = color.l / 100;
  const long = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const medium = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const short = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const channels: [number, number, number] = [
    4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short,
    -1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short,
    -0.0041960863 * long - 0.7034186147 * medium + 1.707614701 * short,
  ];
  return channels.map((channel) => Math.min(1, Math.max(0, channel))) as [number, number, number];
}

function luminance(color: Oklch): number {
  const [red, green, blue] = linear(color);
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function contrast(first: Oklch, second: Oklch): number {
  const [light, dark] = [luminance(first), luminance(second)].sort((a, b) => b - a);
  return (light + 0.05) / (dark + 0.05);
}

describe('the tag tokens', () => {
  it('every_tag_token_pair_meets_4_5_to_1_in_both_themes', () => {
    expect(TAG_TOKENS.map((token) => token.slot)).toEqual(
      Array.from({ length: TAG_SLOTS }, (_, index) => index + 1),
    );
    for (const token of TAG_TOKENS) {
      for (const theme of ['light', 'dark'] as const) {
        const { bg, fg } = token[theme];
        expect({ slot: token.slot, theme, ratio: contrast(bg, fg) >= TAG_CONTRAST }).toEqual({
          slot: token.slot,
          theme,
          ratio: true,
        });
      }
    }
  });

  it('a value without a hue, or with one outside the slots, wears the neutral pair', () => {
    expect(tagSlotOf(TAGGED, 'A')).toBe(1);
    expect(tagSlotOf(TAGGED, 'NS')).toBe(6);
    expect(tagSlotOf(TAGGED, 'TLSA')).toBe(NEUTRAL_SLOT);
    expect(tagSlotOf(TAGGED, null)).toBe(NEUTRAL_SLOT);
    expect(tagSlotOf({ key: 'kind', type: 'tag', hues: { X: 0, Y: 11 } }, 'X')).toBe(NEUTRAL_SLOT);
    expect(tagSlotOf({ key: 'kind', type: 'tag', hues: { Y: 11 } }, 'Y')).toBe(NEUTRAL_SLOT);
  });

  it('a tag column is as wide as its pill and never narrower than the shared minimum', () => {
    const scope = {
      messages: MESSAGES,
      zone: 'UTC',
      locale: 'en',
      choices: () => null,
    };
    const column = toColumn(capable(), TAGGED, scope);
    expect(column.type).toBe('text');
    expect(column.minWidth).toBeGreaterThanOrEqual(TAG_MIN_WIDTH);
    const wide = toColumn(
      capable(),
      { ...TAGGED, hues: { CAA: 8, 'a-much-longer-type': 2 } },
      scope,
    );
    expect(wide.minWidth).toBeGreaterThan(column.minWidth ?? 0);
  });
});

describe('the alternatives of a link', () => {
  const scope = { principal: null, params: {} };

  it('a_link_alternative_whose_condition_holds_wins_and_a_plain_one_ends_the_search', () => {
    expect(linkOf(LINKED, ROWS[0], scope)).toEqual(LINKED.to);
    expect(linkOf(LINKED, ROWS[1], scope)).toEqual({
      screen: 'dns.replica.records',
      params: { id: '$id' },
    });
    expect(linkOf(LINKED, ROWS[2], scope)).toBeNull();
    const first = { ...LINKED, links: [...(LINKED.links ?? [])].reverse() };
    expect(linkOf(first, { ...ROWS[1], held: true }, scope)).toBeNull();
    expect(linkOf({ ...LINKED, to: null, links: [] }, ROWS[0], scope)).toBeNull();
  });
});

describe('a list with tags, link alternatives and fixed rows', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();
  });

  it('a tag cell prints its value in a pill of its hue and a link cell is plain where the alternative says so', async () => {
    const fixture = await render(page());
    const element: HTMLElement = fixture.nativeElement;
    const rows = rowsOf(element);
    const tags = rows.map((row) => row.querySelector<HTMLElement>('[data-column="kind"] .tag'));
    expect(tags.map((tag) => tag?.textContent?.trim())).toEqual(['A', 'NS', 'TLSA']);
    expect(tags.map((tag) => tag?.getAttribute('data-hue'))).toEqual(['1', '6', '10']);
    const anchors = rows.map((row) => row.querySelector('[data-column="name"] a'));
    expect(anchors.map((anchor) => anchor !== null)).toEqual([true, true, false]);
    expect(rows[2].querySelector('[data-column="name"] .plain')?.textContent?.trim()).toBe('c.org');

    must(anchors[1], 'link').dispatchEvent(
      new MouseEvent('click', { bubbles: true, cancelable: true }),
    );
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.replica.records?id=z2');
  });

  it('a link passes a field of the row and a parameter of the screen, and a row without the field has no link', async () => {
    const rows = [
      { ...ROWS[0], object: 'web-1' },
      { ...ROWS[2], object: null },
    ];
    const fixture = await render(page({}, rows), linkedByObject(), { cluster: 'c1' });
    const [linked, bare] = rowsOf(fixture.nativeElement);
    expect(bare.querySelector('[data-column="name"] a')).toBeNull();
    expect(bare.querySelector('[data-column="name"] .plain')?.textContent?.trim()).toBe('c.org');
    bare.click();
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/');
    must(linked.querySelector<HTMLElement>('[data-column="name"] a'), 'link').click();
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.edit?id=web-1&cluster=c1');
  });

  it('a_fixed_row_has_no_checkbox_and_no_row_actions', async () => {
    const fixture = await render(page());
    const element: HTMLElement = fixture.nativeElement;
    const list = fixture.componentInstance;
    const rows = rowsOf(element);
    expect(rows.map((row) => row.hasAttribute('data-fixed'))).toEqual([false, true, false]);
    const guarded = (row: HTMLElement) =>
      [...row.querySelectorAll('.cell_check > *, .kebab')].map((node) =>
        node.hasAttribute('inert'),
      );
    expect(guarded(rows[0])).toEqual([false, false]);
    expect(guarded(rows[1])).toEqual([true, true]);

    const fixed = list.rowActions().map((action) => action.hidden?.(ROWS[1]));
    expect(fixed).toEqual([true, true, true, true]);
    expect(list.rowActions().map((action) => action.hidden?.(ROWS[0]))).toEqual([
      false,
      false,
      false,
      false,
    ]);

    openRow(rows[0]);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.edit?id=z1');
  });

  it('a_fixed_row_keeps_its_row_only_action_in_the_menu_and_stays_out_of_the_selection', async () => {
    const fixture = await render(page(), withRowOnlySuspend());
    const list = fixture.componentInstance;
    const fixed = rowsOf(fixture.nativeElement)[1];
    expect(fixed.hasAttribute('data-fixed')).toBe(true);
    expect(fixed.hasAttribute('data-bare')).toBe(false);
    expect(fixed.querySelector('.cell_check > *')?.hasAttribute('inert')).toBe(true);
    expect(fixed.querySelector('.kebab')?.hasAttribute('inert')).toBe(false);
    const offered = list.rowActions().filter((action) => action.hidden?.(ROWS[1]) !== true);
    expect(offered.map((action) => action.id)).toEqual(['suspend']);
  });

  it('a_row_whose_actions_are_all_hidden_keeps_its_checkbox_and_shows_no_menu', async () => {
    const fixture = await render(page(), withoutActionsOnHeld());
    const rows = rowsOf(fixture.nativeElement);
    expect(rows.map((row) => row.hasAttribute('data-bare'))).toEqual([false, false, true]);
    const inert = (selector: string) =>
      rows.map((row) => row.querySelector(selector)?.hasAttribute('inert'));
    expect(inert('.kebab')).toEqual([false, false, true]);
    expect(inert('.cell_check > *')).toEqual([false, false, false]);
  });

  it('a_row_without_a_default_action_opens_the_link_of_its_primary_column', async () => {
    const fixture = await render(page(), withoutDefault());
    const rows = rowsOf(fixture.nativeElement);
    expect(fixture.componentInstance.clickable()).toBe(true);
    openRow(must(rows[0].querySelector<HTMLElement>('[data-column="kind"]'), 'kind'));
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/dns.zone.edit?id=z1');
  });

  it('a row opens its page under the words of the title its primary cell shows', async () => {
    const descriptor = withoutDefault();
    const ui = descriptor.ui;
    if (!ui) {
      throw new Error('the descriptor has no ui');
    }
    const named: Column = { ...LINKED, links: [], message: true, words_from: 'title' };
    const title = { key: 'dns.zone.restart', params: { name: 'nginx' } };
    const fixture = await render(page({}, [{ ...ROWS[0], title }]), {
      ...descriptor,
      ui: { ...ui, columns: [named, TAGGED] },
    });
    const [row] = rowsOf(fixture.nativeElement);
    expect(row.querySelector('a.link')?.textContent).toBe('Restart nginx');
    openRow(must(row.querySelector<HTMLElement>('[data-column="kind"]'), 'kind'));
    await settle(fixture);
    expect(
      TestBed.inject(PhxTabsService)
        .tabs()
        .map((tab) => tab.label),
    ).toEqual(['Restart nginx']);
  });

  it('a_fixed_row_with_a_link_opens_it_and_one_without_a_link_does_nothing', async () => {
    const linked = await render(page());
    const linkedRows = rowsOf(linked.nativeElement);
    expect(linkedRows[1].hasAttribute('data-idle')).toBe(false);
    openRow(linkedRows[1]);
    await settle(linked);
    expect(TestBed.inject(Router).url).toBe('/f/dns.replica.records?id=z2');
    TestBed.inject(KeelEvents).close();
    TestBed.resetTestingModule();

    const bare = await render(page(), fixedOnHeld());
    const bareRows = rowsOf(bare.nativeElement);
    expect(bareRows.map((row) => row.hasAttribute('data-idle'))).toEqual([false, false, true]);
    openRow(bareRows[2]);
    await settle(bare);
    expect(TestBed.inject(Router).url).toBe('/');
  });

  it('select all takes the rows that are not fixed and a fixed row is never selected', async () => {
    const fixture = await render(page());
    const element: HTMLElement = fixture.nativeElement;
    must(
      element.querySelector<HTMLInputElement>('.header .cell_check input'),
      'select all',
    ).click();
    await settle(fixture);
    expect(fixture.componentInstance.selection()).toEqual(new Set(['z1', 'z3']));
    expect(fixture.componentInstance.selectedRows().map((row) => row['id'])).toEqual(['z1', 'z3']);
  });

  it('the heading of the page replaces the title and the notes stand above the table', async () => {
    const fixture = await render(page({ heading: 'DNS records: a.org', notes: ['One.', 'Two.'] }));
    const element: HTMLElement = fixture.nativeElement;
    expect(
      element.querySelector('phx-page-header h1, phx-page-header .title')?.textContent?.trim(),
    ).toBe('DNS records: a.org');
    const banner = must(element.querySelector('phx-banner.notes'), 'notes');
    expect([...banner.querySelectorAll('p')].map((line) => line.textContent?.trim())).toEqual([
      'One.',
      'Two.',
    ]);
    expect(
      banner.compareDocumentPosition(must(element.querySelector('phx-data-table'), 'table')),
    ).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  });

  it('an empty list puts the notes under the empty title and not above the table', async () => {
    const fixture = await render(
      page({ notes: ['Linked to the primary.', 'Zones appear soon.'] }, []),
    );
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-banner.notes')).toBeNull();
    const empty = must(element.querySelector('phx-data-table .bare'), 'empty state');
    expect(empty.textContent).toContain('No zones yet');
    expect(empty.textContent).toContain('Linked to the primary.\nZones appear soon.');
  });

  it('a page without heading and notes leaves the title and shows no banner', async () => {
    const fixture = await render(page());
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-banner.notes')).toBeNull();
    expect(element.querySelector('phx-page-header')?.textContent).toContain('Zones');
  });
});
