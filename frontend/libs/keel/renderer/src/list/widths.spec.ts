import type { Column } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import { grownTexts, sizedColumns, textsOf } from './widths';

function column(key: string, extra: Partial<PhxColumn<Row>> = {}): PhxColumn<Row> {
  return { key, label: key, type: 'text', width: 'minmax(120px, 120fr)', minWidth: 120, ...extra };
}

function sized(length: number, extra: Partial<PhxColumn<Row>> = {}): PhxColumn<Row> {
  return sizedColumns([column('ip', extra)], { ip: { length, beside: 0 } })[0];
}

describe('the width of a column by its text', () => {
  it('holds a text of up to 16 characters whole and shares the free room evenly', () => {
    expect(sized(15)).toMatchObject({ width: 'minmax(146px, 1fr)', minWidth: 146 });
    expect(sized(16)).toMatchObject({ width: 'minmax(154px, 1fr)', minWidth: 154 });
  });

  it('gives a longer text 160 px and a share of one to four by its length', () => {
    expect([17, 32, 33, 49, 65, 400].map((length) => sized(length).width)).toEqual(
      [1, 1, 2, 3, 4, 4].map((share) => `minmax(160px, ${share}fr)`),
    );
    expect(sized(17).minWidth).toBe(160);
  });

  it('keeps the header whole beside its sort and its filter', () => {
    expect(sized(2, { label: 'Address', sortable: true, filterable: true }).minWidth).toBe(138);
  });

  it('leaves a column of a set width, a toggle and a chips column as they are', () => {
    for (const extra of [{ width: 90 }, { type: 'toggle' }, { type: 'chips' }] as const) {
      expect(sized(40, extra)).toEqual(column('ip', extra));
    }
  });

  it('measures the header, the longest value, the icon and the indent, not an id without a name', () => {
    const wire: Column[] = [
      { key: 'name', type: 'text', primary: true, icon_from: 'icon', nested_from: 'child' },
      { key: 'owner', type: 'text', filter: { remote: 'demo.account.options' } },
    ];
    const rows: Row[] = [
      { name: 'web', owner: '01J8A000000000000000000000', icon: 'globe' },
      { name: 'nginx-proxy', owner: 'a1', child: true },
    ];
    const columns = [
      column('name'),
      column('owner', { value: (row) => (row['owner'] === 'a1' ? 'Acme Ltd' : row['owner']) }),
    ];
    expect(textsOf(columns, wire, rows, {})).toEqual({
      name: { length: 11, beside: 48 },
      owner: { length: 8, beside: 0 },
    });
  });

  it('never shrinks while the list is open', () => {
    const held = { ip: { length: 20, beside: 28 } };
    expect(grownTexts(held, { ip: { length: 4, beside: 0 } })).toEqual(held);
    expect(grownTexts(held, { ip: { length: 30, beside: 0 } })).toEqual({
      ip: { length: 30, beside: 28 },
    });
  });
});
