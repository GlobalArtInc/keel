import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { BreakpointObserver } from '@angular/cdk/layout';
import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Column, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelListComponent, needsOf, toColumn, type Row } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { of } from 'rxjs';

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

async function render(
  descriptor: Descriptor,
  compact: number | null = null,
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
          catalogue: { lang: 'en', messages: MESSAGES },
          answers: { 'auth.method.list': ok({ data: ROWS, total: ROWS.length }) },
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
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.componentRef.setInput('compact', compact);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function cell(element: HTMLElement, row: number, key: string): HTMLElement {
  const rows = [...element.querySelectorAll('[role="row"][aria-rowindex]')].filter(
    (entry) => entry.querySelector('[role="cell"]') !== null,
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
      narrow ? '.card__primary' : '[role="row"][aria-rowindex] [data-column="name"][role="cell"]',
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

  it('a narrow list tags a plain main value too', async () => {
    const plain: Column = { key: 'name', type: 'text', primary: true };
    expect(await tagged(besides(plain), true)).toEqual([null, 'off']);
  });

  it('a wide list draws no tag beside the main value', async () => {
    expect(await tagged(besides(COLUMNS[0] as Column), false)).toEqual([null, null]);
  });

  it('the status word of a row comes from text_from, the tag keeps the word of the value', async () => {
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
    expect(await tagged(descriptor, true)).toEqual([null, 'off']);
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
