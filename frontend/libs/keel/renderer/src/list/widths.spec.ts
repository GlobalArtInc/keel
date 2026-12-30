import type { Column } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import type { KeelListCellText } from './slots';
import { grownTexts, sizedColumns, textsOf } from './widths';

const WORDS = { messages: {}, locale: 'en' };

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

  it('gives a longer text 160 px and a share of two to four by its length', () => {
    expect([17, 32, 33, 48, 49, 400].map((length) => sized(length).width)).toEqual(
      [2, 2, 3, 3, 4, 4].map((share) => `minmax(160px, ${share}fr)`),
    );
    expect(sized(17).minWidth).toBe(160);
  });

  it('never asks less for a longer text and holds the main one whole up to 24 characters', () => {
    const widthsOf = (primary: boolean): (number | undefined)[] =>
      [16, 17, 24, 40].map(
        (length) =>
          sizedColumns([column('domain', { primary })], { domain: { length, beside: 28 } })[0]
            .minWidth,
      );
    expect(widthsOf(false)).toEqual([182, 182, 182, 182]);
    expect(widthsOf(true)).toEqual([182, 190, 246, 246]);
  });

  it('keeps the header whole beside its sort and its filter', () => {
    expect(sized(2, { label: 'Address', sortable: true, filterable: true }).minWidth).toBe(133);
  });

  it('keeps a long text no narrower than its header', () => {
    expect(sized(40, { label: 'The address of the primary server' })).toMatchObject({
      width: 'minmax(264px, 3fr)',
      minWidth: 264,
    });
  });

  it('leaves a column of a set width as it is', () => {
    expect(sized(40, { width: 90 })).toEqual(column('ip', { width: 90 }));
  });

  it('gives tags beside a text a share on the same scale', () => {
    const wire: Column[] = [
      { key: 'email', type: 'text' },
      { key: 'databases', type: 'tags' },
    ];
    const columns = [
      column('email'),
      column('databases', { type: 'chips', width: 'minmax(120px, 480fr)' }),
    ];
    const rows: Row[] = [
      { email: 'a@b.io', databases: ['billing', 'accounting', 'analytics', 'warehouse'] },
    ];
    expect(
      sizedColumns(columns, textsOf(columns, wire, rows, WORDS)).map((sized) => sized.width),
    ).toEqual(['minmax(74px, 1fr)', 'minmax(160px, 3fr)']);
  });

  it('counts the fields of a tag pill and its least width', () => {
    const wire: Column[] = [{ key: 'kind', type: 'tag', primary: true }];
    const lengthOf = (kind: string): number =>
      textsOf([column('kind')], wire, [{ kind }], WORDS)['kind'].length;
    expect([lengthOf('A'), lengthOf('replica-set')]).toEqual([8, 14]);
  });

  it('measures the longest value, the icon and the indent, not an id without a name', () => {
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
    expect(textsOf(columns, wire, rows, WORDS)).toEqual({
      name: { length: 11, beside: 48 },
      owner: { length: 8, beside: 0 },
    });
  });

  it('measures the text an own cell tells instead of the value', () => {
    const wire: Column[] = [{ key: 'name', type: 'text', primary: true }];
    const rows: Row[] = [{ name: 'desk' }, { name: 'a very long name that no cell shows' }];
    const lengthOf = (own: ReadonlyMap<string, KeelListCellText | null>): number =>
      textsOf([column('name')], wire, rows, WORDS, own)['name'].length;
    expect(lengthOf(new Map([['name', () => 'only from 198.51.100.7']]))).toBe(22);
    expect(lengthOf(new Map([['name', null]]))).toBe(35);
  });

  it('never shrinks while the list is open', () => {
    const held = { ip: { length: 20, beside: 28 } };
    expect(grownTexts(held, { ip: { length: 4, beside: 0 } })).toEqual(held);
    expect(grownTexts(held, { ip: { length: 30, beside: 0 } })).toEqual({
      ip: { length: 30, beside: 28 },
    });
  });
});
