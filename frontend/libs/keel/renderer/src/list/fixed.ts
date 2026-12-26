import type { Row } from '../action/runner';

export const FIXED_ATTRIBUTE = 'data-fixed';
export const IDLE_ATTRIBUTE = 'data-idle';
export const BARE_ATTRIBUTE = 'data-bare';

export const ROW_SELECTOR = '[role="row"][aria-rowindex]';
const GUARDED_SELECTOR = '.cell_check > *, .card__check > *';
const MENU_SELECTOR = '.kebab';
export const FIRST_ROW_INDEX = 2;

export function markFixedRows(
  root: ParentNode,
  rows: readonly Row[],
  isFixed: (row: Row) => boolean,
  isIdle: (row: Row) => boolean = () => false,
  isBare: (row: Row) => boolean = isFixed,
): void {
  for (const element of root.querySelectorAll<HTMLElement>(ROW_SELECTOR)) {
    const row = rows[Number(element.getAttribute('aria-rowindex')) - FIRST_ROW_INDEX];
    const fixed = row !== undefined && isFixed(row);
    const bare = row !== undefined && isBare(row);
    element.toggleAttribute(FIXED_ATTRIBUTE, fixed);
    element.toggleAttribute(IDLE_ATTRIBUTE, fixed && isIdle(row));
    element.toggleAttribute(BARE_ATTRIBUTE, bare);
    for (const guarded of element.querySelectorAll<HTMLElement>(GUARDED_SELECTOR)) {
      guarded.toggleAttribute('inert', fixed);
    }
    for (const menu of element.querySelectorAll<HTMLElement>(MENU_SELECTOR)) {
      menu.toggleAttribute('inert', bare);
    }
  }
}
