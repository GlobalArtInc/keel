import { FIRST_ROW_INDEX, ROW_SELECTOR } from './fixed';

export const CURRENT_ATTRIBUTE = 'aria-current';

export function rowElementAt(root: ParentNode, index: number): HTMLElement | null {
  return index < 0
    ? null
    : root.querySelector<HTMLElement>(
        `${ROW_SELECTOR}[aria-rowindex="${index + FIRST_ROW_INDEX}"]`,
      );
}

export function rowIndexOf(element: Element): number {
  const row = element.closest(ROW_SELECTOR);
  return row === null ? -1 : Number(row.getAttribute('aria-rowindex')) - FIRST_ROW_INDEX;
}

export function markCurrentRow(root: ParentNode, current: HTMLElement | null): void {
  for (const element of root.querySelectorAll<HTMLElement>(ROW_SELECTOR)) {
    if (element === current) {
      element.setAttribute(CURRENT_ATTRIBUTE, 'true');
    } else {
      element.removeAttribute(CURRENT_ATTRIBUTE);
    }
  }
}
