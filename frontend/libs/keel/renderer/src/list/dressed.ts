import type { Column, ColumnType } from '@globalart/keel/meta';
import type { Row } from '../action/runner';

export const CELL_ICON_SIZE = 18;
export const CELL_ICON_GAP = 10;
export const CELL_NEST_INDENT = 48;
export const CARD_NEST_INDENT = 40;

const ICON_TYPES: readonly ColumnType[] = ['text', 'link'];
const EMPTY_TYPES: readonly ColumnType[] = ['text', 'link', 'number', 'date', 'datetime'];

export function hasIcon(column: Column): boolean {
  return Boolean(column.icon_from) && ICON_TYPES.includes(column.type);
}

export function nests(column: Column): boolean {
  return column.primary === true && Boolean(column.nested_from) && ICON_TYPES.includes(column.type);
}

export function isNested(column: Column, row: Row): boolean {
  return nests(column) && row[column.nested_from as string] === true;
}

export function isDressed(column: Column): boolean {
  return (
    hasIcon(column) ||
    nests(column) ||
    (Boolean(column.empty_text) && EMPTY_TYPES.includes(column.type))
  );
}

export function iconKindOf(column: Column, row: Row): string | null {
  const value = hasIcon(column) && !isNested(column, row) ? row[column.icon_from as string] : null;
  return typeof value === 'string' && value !== '' ? value : null;
}

export function isBlankCell(value: unknown): boolean {
  return value === null || value === undefined || value === '';
}
