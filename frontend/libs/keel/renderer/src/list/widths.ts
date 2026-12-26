import type { Column, Messages } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import {
  EDIT_ALLOWANCE,
  FILTER_ALLOWANCE,
  SORT_ALLOWANCE,
  emptyWordOf,
  remoteOf,
} from '../columns';
import {
  CELL_ICON_GAP,
  CELL_ICON_SIZE,
  CELL_NEST_INDENT,
  hasIcon,
  isBlankCell,
  isNested,
} from './dressed';

export const GLYPH_WIDTH = 8;
export const SHORT_TEXT_LENGTH = 16;
export const LONG_TEXT_MIN_WIDTH = 160;
export const LONG_TEXT_MAX_SHARE = 4;
const FIRST_CELL_PADDING = 16;
const CELL_PADDING = 10;
export const CELL_FIELDS = FIRST_CELL_PADDING + CELL_PADDING;

export interface CellText {
  length: number;
  beside: number;
}

export type CellTexts = Readonly<Record<string, CellText>>;

export function textsOf(
  columns: readonly PhxColumn<Row>[],
  wire: readonly Column[],
  rows: readonly Row[],
  messages: Messages,
): CellTexts {
  const texts: Record<string, CellText> = {};
  for (const column of columns.filter(isFlexible)) {
    const source = wire.find((candidate) => candidate.key === column.key);
    if (source === undefined) {
      continue;
    }
    const empty = emptyWordOf(source, messages) ?? '';
    const remote = remoteOf(source) !== null;
    let length = lengthOf(column.label);
    let beside = 0;
    for (const row of rows) {
      const value = column.value ? column.value(row) : row[column.key];
      const unnamed = remote && value === row[column.key];
      if (!unnamed) {
        length = Math.max(length, lengthOf(isBlankCell(value) ? empty : String(value)));
      }
      beside = Math.max(beside, besideOf(source, row));
    }
    texts[column.key] = { length, beside: beside + (column.editable ? EDIT_ALLOWANCE : 0) };
  }
  return texts;
}

export function grownTexts(held: CellTexts, seen: CellTexts): CellTexts {
  const texts: Record<string, CellText> = { ...held };
  for (const [key, text] of Object.entries(seen)) {
    const before = texts[key];
    texts[key] =
      before === undefined
        ? text
        : {
            length: Math.max(before.length, text.length),
            beside: Math.max(before.beside, text.beside),
          };
  }
  return texts;
}

export function sizedColumns(
  columns: readonly PhxColumn<Row>[],
  texts: CellTexts,
): PhxColumn<Row>[] {
  return columns.map((column) => {
    const text = texts[column.key];
    if (!isFlexible(column) || text === undefined) {
      return column;
    }
    if (text.length > SHORT_TEXT_LENGTH) {
      const share = Math.min(LONG_TEXT_MAX_SHARE, Math.ceil(text.length / SHORT_TEXT_LENGTH) - 1);
      return {
        ...column,
        width: `minmax(${LONG_TEXT_MIN_WIDTH}px, ${share}fr)`,
        minWidth: LONG_TEXT_MIN_WIDTH,
      };
    }
    const controls =
      (column.sortable ? SORT_ALLOWANCE : 0) + (column.filterable ? FILTER_ALLOWANCE : 0);
    const width = Math.max(
      text.length * GLYPH_WIDTH + CELL_FIELDS + text.beside,
      lengthOf(column.label) * GLYPH_WIDTH + CELL_FIELDS + controls,
    );
    return { ...column, width: `minmax(${width}px, 1fr)`, minWidth: width };
  });
}

function isFlexible(column: PhxColumn<Row>): boolean {
  return typeof column.width === 'string' && (column.type === 'text' || column.type === 'link');
}

function besideOf(column: Column, row: Row): number {
  if (isNested(column, row)) {
    return CELL_NEST_INDENT;
  }
  return hasIcon(column) ? CELL_ICON_SIZE + CELL_ICON_GAP : 0;
}

function lengthOf(text: string): number {
  return [...text].length;
}
