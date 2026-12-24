import type { BootWidget } from '@globalart/keel/meta';

export const FLOW = 'flow';
export const MAIN = 'main';
export const ASIDE = 'aside';

export interface CardColumn {
  id: string;
  cards: readonly BootWidget[];
}

export interface ColumnOptions {
  narrow: boolean;
  first: string | null;
}

export function columnsOf(cards: readonly BootWidget[], options: ColumnOptions): CardColumn[] {
  const main = cards.filter((card) => card.aside !== true);
  const aside = cards.filter((card) => card.aside === true);
  if (options.narrow) {
    const flat = [...main, ...aside];
    const lifted = flat.filter((card) => card.func === options.first);
    return [
      { id: FLOW, cards: [...lifted, ...flat.filter((card) => card.func !== options.first)] },
    ];
  }
  if (main.length === 0 || aside.length === 0) {
    return [{ id: FLOW, cards }];
  }
  return [
    { id: MAIN, cards: main },
    { id: ASIDE, cards: aside },
  ];
}
