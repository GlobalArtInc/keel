import type { Column } from '@globalart/keel/meta';
import type { PhxColumn, PhxStatusValue } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import {
  EDIT_ALLOWANCE,
  FILTER_ALLOWANCE,
  PAGE_LABEL_MAX_WIDTH,
  SORT_ALLOWANCE,
  STATUS_MARK_WIDTH,
  TEXT_MAX_NEED,
  chipsWidthOf,
  emptyWordOf,
  remoteOf,
  textWidthOf,
} from '../columns';
import { dateFormatter } from '../intl';
import { bytesText, type BytesWords } from './bytes';
import {
  CELL_ICON_GAP,
  CELL_ICON_SIZE,
  CELL_NEST_INDENT,
  hasIcon,
  isBlankCell,
  isNested,
} from './dressed';
import { hasAlternatives } from './links';
import { dateOf, isRelative, relativeText } from './relative';
import type { KeelListCellText } from './slots';
import { TAG_MIN_WIDTH, TAG_PADDING } from './tag';

export const GLYPH_WIDTH = 8;
export const SHORT_TEXT_LENGTH = 16;
export const LONG_TEXT_MIN_WIDTH = 160;
export const LONG_TEXT_MAX_SHARE = 4;
const PRIMARY_TEXT_LENGTH = 24;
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
  words: BytesWords,
  own: ReadonlyMap<string, KeelListCellText | null> = new Map(),
): CellTexts {
  const texts: Record<string, CellText> = {};
  for (const column of columns.filter(isFlexible)) {
    const source = wire.find((candidate) => candidate.key === column.key);
    if (source === undefined) {
      continue;
    }
    const empty = emptyWordOf(source, words.messages) ?? '';
    const remote = remoteOf(source) !== null;
    const told = own.get(column.key) ?? null;
    let length = 0;
    let beside = 0;
    for (const row of rows) {
      const value = column.value ? column.value(row) : row[column.key];
      const unnamed = remote && value === row[column.key];
      if (told !== null) {
        length = Math.max(length, lengthOf(told(row)));
      } else if (!unnamed) {
        length = Math.max(
          length,
          isBlankCell(value) ? lengthOf(empty) : shownLengthOf(column, source, value, words),
        );
      }
      beside = Math.max(beside, besideOf(column, source, row));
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
  fromPage: ReadonlySet<string> = new Set(),
): PhxColumn<Row>[] {
  return columns.map((column) => {
    const text = texts[column.key];
    if (!isFlexible(column) || text === undefined) {
      return column;
    }
    const long = text.length > SHORT_TEXT_LENGTH;
    const share = long
      ? Math.min(LONG_TEXT_MAX_SHARE, Math.ceil(text.length / SHORT_TEXT_LENGTH))
      : 1;
    const header = headerWidthOf(column);
    const held = Math.min(text.length, column.primary ? PRIMARY_TEXT_LENGTH : SHORT_TEXT_LENGTH);
    const value = held * GLYPH_WIDTH + CELL_FIELDS + text.beside;
    const width = Math.max(
      fromPage.has(column.key) ? Math.min(header, PAGE_LABEL_MAX_WIDTH) : header,
      long ? Math.max(LONG_TEXT_MIN_WIDTH, value) : value,
    );
    return { ...column, width: `minmax(${width}px, ${share}fr)`, minWidth: width };
  });
}

export function roomyColumns(
  columns: PhxColumn<Row>[],
  hidden: readonly string[],
  texts: CellTexts,
  widths: Readonly<Record<string, number>>,
  room: number,
): PhxColumn<Row>[] {
  const spare = columns
    .filter((column) => !hidden.includes(column.key))
    .reduce((left, column) => left - (widths[column.key] ?? column.minWidth ?? 0), room);
  if (spare <= 0) {
    return columns;
  }
  return columns.map((column) => {
    const text = texts[column.key];
    if (!column.primary || !isFlexible(column) || text === undefined) {
      return column;
    }
    const held = column.minWidth ?? 0;
    const whole = Math.min(TEXT_MAX_NEED, text.length * GLYPH_WIDTH + CELL_FIELDS + text.beside);
    const floor = Math.min(whole, held + spare);
    return floor > held
      ? { ...column, width: String(column.width).replace(`${held}px`, `${floor}px`) }
      : column;
  });
}

function isFlexible(column: PhxColumn<Row>): boolean {
  return typeof column.width === 'string';
}

function headerWidthOf(column: PhxColumn<Row>): number {
  const controls =
    (column.sortable ? SORT_ALLOWANCE : 0) + (column.filterable ? FILTER_ALLOWANCE : 0);
  return Math.ceil(textWidthOf(column.label) + CELL_FIELDS + controls);
}

function shownLengthOf(
  column: PhxColumn<Row>,
  source: Column,
  value: unknown,
  words: BytesWords,
): number {
  if (column.type === 'chips') {
    return glyphsOf(chipsWidthOf(value));
  }
  const length = lengthOf(shownTextOf(column, source, value, words));
  return source.type === 'tag'
    ? glyphsOf(Math.max(TAG_MIN_WIDTH, length * GLYPH_WIDTH + TAG_PADDING))
    : length;
}

function shownTextOf(
  column: PhxColumn<Row>,
  source: Column,
  value: unknown,
  words: BytesWords,
): string {
  switch (column.type) {
    case 'status':
      return (value as PhxStatusValue).label ?? '';
    case 'icon':
    case 'toggle':
      return '';
    case 'date':
      return momentTextOf(column, source, value, words.locale);
    default:
      return source.type === 'bytes' ? bytesText(value, words) : String(value);
  }
}

function momentTextOf(
  column: PhxColumn<Row>,
  source: Column,
  value: unknown,
  locale: string,
): string {
  const date = dateOf(value);
  if (date === null) {
    return String(value);
  }
  return isRelative(source) && !hasAlternatives(source)
    ? relativeText(Date.now(), date.getTime(), locale)
    : dateFormatter(column.locale, column.dateFormat ?? {}).format(date);
}

function besideOf(column: PhxColumn<Row>, source: Column, row: Row): number {
  if (isNested(source, row)) {
    return CELL_NEST_INDENT;
  }
  if (column.type === 'status') {
    return STATUS_MARK_WIDTH;
  }
  return hasIcon(source) ? CELL_ICON_SIZE + CELL_ICON_GAP : 0;
}

function glyphsOf(width: number): number {
  return Math.ceil(width / GLYPH_WIDTH);
}

function lengthOf(text: string): number {
  return [...text].length;
}
