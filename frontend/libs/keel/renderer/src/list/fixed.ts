import type { Row } from '../action/runner';

export const FIXED_ATTRIBUTE = 'data-fixed';

const ROW_SELECTOR = '[role="row"][aria-rowindex]';
const GUARDED_SELECTOR = '.cell_check > *, .card__check > *, .kebab';
const FIRST_ROW_INDEX = 2;

export function markFixedRows(
  root: ParentNode,
  rows: readonly Row[],
  isFixed: (row: Row) => boolean,
): void {
  for (const element of root.querySelectorAll<HTMLElement>(ROW_SELECTOR)) {
    const row = rows[Number(element.getAttribute('aria-rowindex')) - FIRST_ROW_INDEX];
    const fixed = row !== undefined && isFixed(row);
    element.toggleAttribute(FIXED_ATTRIBUTE, fixed);
    for (const guarded of element.querySelectorAll<HTMLElement>(GUARDED_SELECTOR)) {
      guarded.toggleAttribute('inert', fixed);
    }
  }
}
