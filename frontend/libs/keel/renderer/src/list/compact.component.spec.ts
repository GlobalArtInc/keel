import { ApplicationRef } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import type { PhxRowAction } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import type { CompactColumn } from './compact';
import { KeelCompactTableComponent } from './compact.component';

const GLYPH = 7;
const PADDING = 16;
let available = 1000;

function widthOf(table: HTMLTableElement): number {
  const columns = table.rows[0]?.cells.length ?? 0;
  let total = 0;
  for (let index = 0; index < columns; index += 1) {
    let widest = 0;
    for (const row of Array.from(table.rows)) {
      const cell = row.cells[index];
      if (cell !== undefined && getComputedStyle(row.parentElement as Element).display !== 'none') {
        widest = Math.max(widest, (cell.textContent ?? '').trim().length * GLYPH);
      }
    }
    total += widest + PADDING;
  }
  return total;
}

function column(
  key: string,
  kind: CompactColumn['kind'],
  tags: readonly CompactColumn[] = [],
): CompactColumn {
  return {
    key,
    label: key[0]?.toUpperCase() + key.slice(1),
    kind,
    read: (row: Row) => row[key],
    locale: 'en',
    format: { timeStyle: 'medium', timeZone: 'UTC' },
    full: { dateStyle: 'medium', timeStyle: 'short', timeZone: 'UTC' },
    tags,
  };
}

const VIEW: PhxRowAction<Row> = { id: 'view', label: 'View' };
const TASKS: Row[] = [
  {
    id: 't1',
    task: 'Take over databases',
    started: '2026-12-20T11:02:14Z',
    finished: '2026-12-20T11:02:19Z',
    state: { status: 'success', label: 'Done' },
  },
  {
    id: 't2',
    task: 'Delete account 3F9K2',
    started: '2026-12-23T09:00:00Z',
    finished: '2026-12-23T09:00:30Z',
    state: { status: 'danger', label: 'Failed' },
  },
];

function cells(fixture: ComponentFixture<KeelCompactTableComponent>, row: number): string[] {
  const element = fixture.nativeElement as HTMLElement;
  return Array.from(element.querySelectorAll('tbody tr')[row]?.children ?? []).map(
    (cell) => cell.textContent?.trim() ?? '',
  );
}

function heads(fixture: ComponentFixture<KeelCompactTableComponent>): string[] {
  const element = fixture.nativeElement as HTMLElement;
  return Array.from(element.querySelectorAll('thead th')).map(
    (head) => head.textContent?.trim() ?? '',
  );
}

async function show(
  inputs: Record<string, unknown>,
  width: number,
): Promise<ComponentFixture<KeelCompactTableComponent>> {
  available = width;
  const fixture = TestBed.createComponent(KeelCompactTableComponent);
  for (const [name, value] of Object.entries(inputs)) {
    fixture.componentRef.setInput(name, value);
  }
  for (let round = 0; round < 6; round += 1) {
    fixture.detectChanges();
    await fixture.whenStable();
    TestBed.inject(ApplicationRef).tick();
  }
  return fixture;
}

describe('a compact list drawn as a table', () => {
  const offset = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetWidth');
  const client = Object.getOwnPropertyDescriptor(Element.prototype, 'clientWidth');

  beforeAll(() => {
    Object.defineProperty(HTMLElement.prototype, 'offsetWidth', {
      configurable: true,
      get(this: HTMLElement) {
        return this instanceof HTMLTableElement ? widthOf(this) : 0;
      },
    });
    Object.defineProperty(Element.prototype, 'clientWidth', {
      configurable: true,
      get(this: Element) {
        return this.classList.contains('wrap') ? available : 0;
      },
    });
  });

  afterAll(() => {
    if (offset !== undefined) {
      Object.defineProperty(HTMLElement.prototype, 'offsetWidth', offset);
    }
    if (client !== undefined) {
      Object.defineProperty(Element.prototype, 'clientWidth', client);
    }
  });

  const tasks = (): Record<string, unknown> => ({
    columns: [
      column('task', 'text'),
      column('started', 'moment'),
      column('finished', 'moment'),
      column('state', 'status'),
    ],
    rows: TASKS,
    rowKey: 'id',
    action: VIEW,
  });

  const natural = async (): Promise<number> => {
    const fixture = await show(tasks(), 10_000);
    return widthOf(
      (fixture.nativeElement as HTMLElement).querySelector('table') as HTMLTableElement,
    );
  };
  const statuses = (fixture: ComponentFixture<KeelCompactTableComponent>): number =>
    (fixture.nativeElement as HTMLElement).querySelectorAll('.status').length;

  it('keeps every named column and the word of a status when the card is wide', async () => {
    const fixture = await show(tasks(), await natural());
    expect(heads(fixture)).toEqual(['Task', 'Started', 'Finished', 'State', 'View']);
    expect(cells(fixture, 1)).toEqual([
      'Delete account 3F9K2',
      '9:00:00 AM',
      '9:00:30 AM',
      'Failed',
      'View',
    ]);
    expect(statuses(fixture)).toBe(2);
  });

  it('draws a dash and no mark for a status without a value, as a word and as a dot', async () => {
    const blank = TASKS.map((row, index) => (index === 0 ? { ...row, state: null } : row));
    const wide = await show({ ...tasks(), rows: blank }, await natural());
    expect(statuses(wide)).toBe(1);
    expect((wide.nativeElement as HTMLElement).querySelectorAll('tbody .mark')).toHaveLength(1);
    expect(cells(wide, 0)[3]).toBe('—');
    const narrow = await show({ ...tasks(), rows: blank }, (await natural()) - 1);
    expect((narrow.nativeElement as HTMLElement).querySelectorAll('tbody .mark')).toHaveLength(1);
  });

  it('draws a dash for an empty cell whose attached tags are empty too', async () => {
    const inputs = {
      ...tasks(),
      columns: [column('task', 'text', [column('env', 'tag')])],
      rows: [
        { id: 't1', task: '', env: '' },
        { id: 't2', task: '', env: 'prod' },
      ],
    };
    const fixture = await show(inputs, 10_000);
    expect(cells(fixture, 0)[0]).toBe('—');
    expect(cells(fixture, 1)[0]).toBe('prod');
  });

  it('gives a status its dot alone before it lets a column go, and the dot still names itself', async () => {
    const nat = await natural();
    const fixture = await show(tasks(), nat - 1);
    expect(heads(fixture)).toEqual(['Task', 'Started', 'Finished', 'State', 'View']);
    expect(statuses(fixture)).toBe(0);
    expect(cells(fixture, 0)[3]).toBe('');
    expect(
      (fixture.nativeElement as HTMLElement).querySelector('th[data-column="task"] .sr'),
    ).toBeNull();
    expect(
      (fixture.nativeElement as HTMLElement).querySelector('th[data-column="state"] .sr')
        ?.textContent,
    ).toBe('State');
    const mark = (fixture.nativeElement as HTMLElement).querySelectorAll('tbody .mark')[1];
    expect(mark?.getAttribute('aria-label')).toBe('Failed');
    expect(mark?.getAttribute('title')).toBe('Failed');
    expect(mark?.getAttribute('data-status')).toBe('danger');
  });

  it('then shortens a moment, and only then lets the last column that is neither first nor a status go', async () => {
    const element = (fixture: ComponentFixture<KeelCompactTableComponent>): HTMLElement =>
      fixture.nativeElement as HTMLElement;
    const dotted = (await natural()) - 7;
    const shortened = await show(tasks(), dotted - 1);
    expect(heads(shortened)).toEqual(['Task', 'Started', 'Finished', 'State', 'View']);
    expect(cells(shortened, 0)[1]).toBe('Dec 20');
    expect(
      element(shortened).querySelector('td[data-column="started"] .text')?.getAttribute('title'),
    ).toMatch(/11:02 AM/);
    const own = { ...tasks(), rows: [{ ...TASKS[0], started: new Date().toISOString() }] };
    const wide = await show(own, 10_000);
    const ownWidth = widthOf(element(wide).querySelector('table') as HTMLTableElement);
    const today = await show(own, ownWidth - 8);
    expect(cells(today, 0)[1]).toMatch(/^\d{1,2}:\d{2}\s?[AP]M$/);
    const table = element(shortened).querySelector('table') as HTMLTableElement;
    const small = widthOf(table);
    const one = await show(tasks(), small - 1);
    expect(heads(one)).toEqual(['Task', 'Started', 'State', 'View']);
    const two = await show(tasks(), small - 72 - 1);
    expect(heads(two)).toEqual(['Task', 'State', 'View']);
    const none = await show(tasks(), 10);
    expect(heads(none)).toEqual(['Task', 'State', 'View']);
    expect(element(none).querySelector('.table_clip')).not.toBeNull();
    expect(element(one).querySelector('.table_clip')).toBeNull();
  });

  it('offers the row action as a button at every width and runs it for its row without opening the row', async () => {
    const fixture = await show({ ...tasks(), clickable: true }, 10);
    const acts: unknown[] = [];
    const clicks: unknown[] = [];
    fixture.componentInstance.act.subscribe((event) => acts.push(event.row['id']));
    fixture.componentInstance.rowClick.subscribe((row) => clicks.push(row['id']));
    const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll<HTMLButtonElement>(
      'button[data-action="view"]',
    );
    expect(buttons).toHaveLength(2);
    buttons[1]?.click();
    expect(acts).toEqual(['t2']);
    expect(clicks).toEqual([]);
    (fixture.nativeElement as HTMLElement)
      .querySelectorAll('tbody tr')[0]
      ?.dispatchEvent(new Event('click'));
    expect(clicks).toEqual(['t1']);
  });

  it('tells a relative moment as an age with the full moment for the pointer and the reader, the tag right after it', async () => {
    const tag = column('session', 'tag');
    const seen = column('seen', 'relative', [tag]);
    const fixture = await show(
      {
        columns: [column('user', 'text'), seen],
        rows: [
          {
            id: 'a',
            user: 'root',
            seen: new Date(Date.now() - 1000).toISOString(),
            session: 'this session',
          },
          {
            id: 'b',
            user: 'root',
            seen: new Date(Date.now() - 4 * 3600 * 1000).toISOString(),
            session: null,
          },
        ],
        rowKey: 'id',
      },
      1000,
    );
    expect(heads(fixture)).toEqual(['User', 'Seen']);
    const span = (fixture.nativeElement as HTMLElement).querySelector(
      'td[data-column="seen"] .text',
    );
    const full = span?.getAttribute('title');
    expect(full).toMatch(/\d{4}/);
    expect(cells(fixture, 0)).toEqual(['root', `now${full}this session`]);
    expect(cells(fixture, 1)[1]).toMatch(/^4\s?h/);
    expect((fixture.nativeElement as HTMLElement).querySelectorAll('.tag')).toHaveLength(1);
  });
});
