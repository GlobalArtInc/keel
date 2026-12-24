import type { BootWidget } from '@globalart/keel/meta';
import { ASIDE, FLOW, MAIN, columnsOf } from './columns';

const card = (func: string, aside = false): BootWidget => ({
  kind: 'props',
  func,
  ...(aside ? { aside: true } : {}),
});

const CARDS = [card('a'), card('p', true), card('b'), card('s', true)];

function ids(columns: ReturnType<typeof columnsOf>): string[][] {
  return columns.map((column) => column.cards.map((item) => item.func));
}

describe('the columns of the home cards', () => {
  it('splits the cards by their aside flag keeping the order inside each column', () => {
    const columns = columnsOf(CARDS, { narrow: false, first: null });
    expect(columns.map((column) => column.id)).toEqual([MAIN, ASIDE]);
    expect(ids(columns)).toEqual([
      ['a', 'b'],
      ['p', 's'],
    ]);
  });

  it('flows every card in one column when only one side has cards', () => {
    const only = [card('a'), card('b')];
    expect(columnsOf(only, { narrow: false, first: null })).toEqual([{ id: FLOW, cards: only }]);
    const side = [card('p', true)];
    expect(columnsOf(side, { narrow: false, first: null })).toEqual([{ id: FLOW, cards: side }]);
  });

  it('puts the left cards and then the right ones in one column when narrow, the first card named on top', () => {
    expect(ids(columnsOf(CARDS, { narrow: true, first: null }))).toEqual([['a', 'b', 'p', 's']]);
    expect(ids(columnsOf(CARDS, { narrow: true, first: 's' }))).toEqual([['s', 'a', 'b', 'p']]);
    expect(ids(columnsOf(CARDS, { narrow: true, first: 'gone' }))).toEqual([['a', 'b', 'p', 's']]);
  });
});
