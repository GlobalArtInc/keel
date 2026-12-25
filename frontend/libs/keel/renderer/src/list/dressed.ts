import type { Column, ColumnType } from '@globalart/keel/meta';
import type { Row } from '../action/runner';

export const CELL_ICON_SIZE = 18;
export const CELL_ICON_GAP = 10;

const ICON_TYPES: readonly ColumnType[] = ['text', 'link'];
const EMPTY_TYPES: readonly ColumnType[] = ['text', 'link', 'number', 'date', 'datetime'];

export function hasIcon(column: Column): boolean {
  return Boolean(column.icon_from) && ICON_TYPES.includes(column.type);
}

export function isDressed(column: Column): boolean {
  return hasIcon(column) || (Boolean(column.empty_text) && EMPTY_TYPES.includes(column.type));
}

export function iconKindOf(column: Column, row: Row): string | null {
  const value = hasIcon(column) ? row[column.icon_from as string] : null;
  return typeof value === 'string' && value !== '' ? value : null;
}

export function isBlankCell(value: unknown): boolean {
  return value === null || value === undefined || value === '';
}
