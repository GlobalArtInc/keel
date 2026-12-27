import { UTC, type TaskTitle } from '@globalart/keel/client';
import {
  entityPrefix,
  format,
  lookup,
  ownText,
  type Choice,
  type Column,
  type ColumnType,
  type Descriptor,
  type ErrorCode,
  type Messages,
  type PageColumn,
  type Tone,
} from '@globalart/keel/meta';
import type { RemoteOptions } from '@globalart/keel/forms';
import type {
  PhxColumn,
  PhxColumnEdit,
  PhxColumnFilterOption,
  PhxColumnType,
  PhxIconValue,
  PhxStatusValue,
  PhxTableStatus,
} from '@globalart/phoenix-ui';
import type { Row } from './action/runner';
import { dateFormatter, numberFormatter, usableZone } from './intl';
import { FALSE_KEY, TRUE_KEY } from './messages';
import { bytesText, widestBytes } from './list/bytes';
import { CELL_ICON_GAP, CELL_ICON_SIZE, CELL_NEST_INDENT, hasIcon, isNested } from './list/dressed';
import { hasAlternatives, mayBePlain } from './list/links';
import { offeredFilter } from './list/scope';
import { isRelative, relativeText } from './list/relative';
import { TAG_MIN_WIDTH, TAG_PADDING } from './list/tag';

export const COLUMN_TYPES: Readonly<Record<ColumnType, PhxColumnType>> = {
  text: 'text',
  number: 'number',
  link: 'link',
  status: 'status',
  toggle: 'toggle',
  date: 'date',
  datetime: 'date',
  boolean: 'icon',
  tag: 'text',
  bytes: 'number',
  tags: 'chips',
};

export const TONES: Readonly<Record<Tone, PhxTableStatus>> = {
  success: 'success',
  warning: 'warning',
  danger: 'danger',
  info: 'info',
  neutral: 'default',
};

export const NO_STATUS = 'none' as string as PhxTableStatus;

export const CELL_EDIT_TYPES: readonly ColumnType[] = ['status', 'number', 'text'];

export const PRIMARY_MIN_WIDTH = 220;
export const WRAPPED_MIN_WIDTH = 360;
export const SELECT_WIDTH = 46;
export const ACTIONS_WIDTH = 56;
export const MOBILE_QUERY = '(max-width: 640px)';
export const TEXT_MIN_WIDTH = 120;
export const TEXT_MAX_NEED = 480;
export const PAGE_LABEL_MAX_WIDTH = 240;
const LATIN_GLYPH_WIDTH = 7.2;
const CYRILLIC_GLYPH_WIDTH = 9;
const WIDE_CYRILLIC_GLYPH_WIDTH = 12;
const WIDE_CYRILLIC = 'ЖМШЩЮЫФДжмшщюыф';
const CELL_PADDING = 24;
export const SORT_ALLOWANCE = 28;
export const FILTER_ALLOWANCE = 28;
export const EDIT_ALLOWANCE = 28;
export const STATUS_MARK_WIDTH = 16;
const STATUS_GLYPH_WIDTH = 8.4;
const STATUS_DEFAULT_LENGTH = 12;
const NUMBER_LENGTH = 8;
const ICON_WIDTH = 16;
const CHIP_PADDING = 18;
const CHIP_GAP = 4;
const TOGGLE_WIDTH = 36;
const SAMPLE_MONTHS = 12;
const SAMPLE_AGES = [
  0, 3540, 82_800, 86_400, 172_800, 2_505_600, 2_592_000, 28_512_000, 31_536_000, 315_360_000,
];
const CYRILLIC = /\p{Script=Cyrillic}/u;
const MESSAGE_KEY = /^[^\s.]+(\.[^\s.]+)+$/;
const PLACEHOLDERS = /\{([A-Za-z_][A-Za-z0-9_]*)\}/g;
const REASON = ': ';
const CUTS = [REASON, ' ('];
const ERROR_FIELD = /^at \S+(?: |$)/;
const TITLE_SUFFIX = '.title';
const WORDS_KEPT = 2;
const ERROR_CODES: Record<ErrorCode, true> = {
  validation: true,
  forbidden: true,
  forbidden_field: true,
  unauthenticated: true,
  not_found: true,
  conflict: true,
  idempotency_mismatch: true,
  limit_exceeded: true,
  license: true,
  rate_limited: true,
  unavailable: true,
  peer: true,
  internal: true,
};

export const SHORT_MOMENT_FORMAT: Intl.DateTimeFormatOptions = {
  month: 'short',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
};
export const DAY_FORMAT: Intl.DateTimeFormatOptions = { dateStyle: 'medium' };
export const MOMENT_FORMAT: Intl.DateTimeFormatOptions = {
  dateStyle: 'medium',
  timeStyle: 'short',
};

export type RemoteState = Pick<RemoteOptions, 'loading' | 'more'>;

export interface ColumnScope {
  messages: Messages;
  zone: string;
  locale: string;
  choices(func: string): readonly Choice[] | null;
  remote?(func: string): RemoteState | null;
  label?(func: string, value: string): string | null;
  needs?: Readonly<Record<string, number>>;
  dense?: boolean;
  narrow?: boolean;
  params?: Readonly<Record<string, unknown>>;
}

export interface ColumnTotal {
  key: string;
  label: string;
  value: string;
}

export function columnLabel(descriptor: Descriptor, key: string, messages: Messages): string {
  const labelKey = `${entityPrefix(descriptor.name)}.column.${key}`;
  return lookup(messages, labelKey) ?? labelKey;
}

export function columnsOf(descriptor: Descriptor, scope: ColumnScope): PhxColumn<Row>[] {
  return (descriptor.ui?.columns ?? []).map((column) => toColumn(descriptor, column, scope));
}

export function toColumn(
  descriptor: Descriptor,
  column: Column,
  scope: ColumnScope,
): PhxColumn<Row> {
  const prefix = entityPrefix(descriptor.name);
  const mapped: PhxColumn<Row> = {
    key: column.key,
    label: columnLabel(descriptor, column.key, scope.messages),
    type: COLUMN_TYPES[column.type],
  };
  const words = flagWordsOf(descriptor, column, scope.messages);
  if (words !== null) {
    mapped.type = 'status';
  }
  if (mayBePlain(column)) {
    mapped.type = 'text';
  }
  if (column.sortable) {
    mapped.sortable = true;
  }
  if (column.primary) {
    mapped.primary = true;
  }
  const sizing = sizingOf(descriptor, column, scope);
  mapped.width = sizing.width;
  mapped.minWidth = sizing.minWidth;
  switch (column.type) {
    case 'status': {
      const map = column.map ?? {};
      const valuePrefix = `${prefix}.${column.key}`;
      mapped.value = (row) => {
        const shown = statusOf(row[column.key], map, valuePrefix, scope.messages);
        const word = ownWordOf(column, row);
        return word === null || shown.status === NO_STATUS ? shown : { ...shown, label: word };
      };
      break;
    }
    case 'boolean': {
      const valuePrefix = `${prefix}.${column.key}`;
      mapped.value =
        words === null
          ? (row) => flagOf(row[column.key], scope.messages)
          : (row) => statusOf(row[column.key], {}, valuePrefix, scope.messages);
      break;
    }
    case 'date':
      mapped.locale = scope.locale;
      mapped.dateFormat = { ...DAY_FORMAT, timeZone: UTC };
      break;
    case 'datetime':
      mapped.locale = scope.locale;
      mapped.dateFormat = {
        ...(scope.dense === true ? SHORT_MOMENT_FORMAT : MOMENT_FORMAT),
        timeZone: usableZone(scope.zone),
      };
      break;
    case 'text':
    case 'link':
      mapped.value = textValueOf(column, prefix, scope.messages, scope.label?.bind(scope));
      break;
    case 'tag':
      mapped.value = (row) => shownOf(row[column.key]);
      break;
    case 'tags':
      if (joinsTags(scope)) {
        mapped.type = 'text';
        mapped.value = (row) => compactOf(row[column.key]);
      }
      break;
    default:
      break;
  }
  const filter = offeredFilter(column, scope.params);
  if (filter !== null) {
    mapped.filterable = true;
    if ('options' in filter) {
      mapped.filterOptions = filter.options.map((value) =>
        staticOption(prefix, column.key, value, scope.messages),
      );
    } else {
      mapped.filterOptions = (scope.choices(filter.remote) ?? []).map(remoteOption);
      const state = scope.remote?.(filter.remote) ?? null;
      if (state !== null) {
        mapped.filterRemote = true;
        mapped.filterLoading = state.loading();
        mapped.filterMore = state.more();
      }
    }
  }
  const edit = cellEditOf(column, prefix, scope.messages);
  if (edit !== null) {
    mapped.editable = true;
    mapped.edit = edit;
  }
  return mapped;
}

export function pageColumnOf(
  descriptor: Descriptor,
  column: PageColumn,
  scope: ColumnScope,
): PhxColumn<Row> {
  const mapped: PhxColumn<Row> = {
    key: column.key,
    label: column.label,
    type: COLUMN_TYPES[column.type],
  };
  const label = Math.min(textWidthOf(column.label) + CELL_PADDING, PAGE_LABEL_MAX_WIDTH);
  if (column.type === 'text') {
    return {
      ...mapped,
      ...sharedOf(Math.ceil(Math.max(TEXT_MIN_WIDTH, label)), undefined),
      value: (row) => compactOf(row[column.key]),
    };
  }
  const width = Math.ceil(Math.max(contentWidthOf(descriptor, column, scope), label));
  const sized = { ...mapped, width, minWidth: width };
  return column.type === 'boolean'
    ? { ...sized, value: (row) => flagOf(row[column.key], scope.messages) }
    : sized;
}

export interface ColumnSizing {
  width: number | string;
  minWidth: number;
}

export function sizingOf(descriptor: Descriptor, column: Column, scope: ColumnScope): ColumnSizing {
  const label = labelWidthOf(descriptor, column, scope.messages);
  if (column.primary) {
    const floor =
      scope.dense === true
        ? TEXT_MIN_WIDTH
        : wrapsOf(column)
          ? WRAPPED_MIN_WIDTH
          : PRIMARY_MIN_WIDTH;
    return sharedOf(Math.ceil(Math.max(floor, label)), scope.needs?.[column.key]);
  }
  switch (column.type) {
    case 'text':
    case 'link':
    case 'tags': {
      return sharedOf(Math.ceil(Math.max(TEXT_MIN_WIDTH, label)), scope.needs?.[column.key]);
    }
    default: {
      const width = Math.ceil(
        Math.max(
          contentWidthOf(descriptor, column, scope),
          label,
          emptyWidthOf(column, scope.messages),
          Math.min(scope.needs?.[column.key] ?? 0, TEXT_MAX_NEED),
        ),
      );
      return { width, minWidth: width };
    }
  }
}

export function emptyWordOf(column: Column, messages: Messages): string | null {
  const key = column.empty_text ?? null;
  return key === null ? null : (lookup(messages, key) ?? key);
}

function emptyWidthOf(column: Column, messages: Messages): number {
  const word = emptyWordOf(column, messages);
  return word === null ? 0 : textWidthOf(word) + CELL_PADDING;
}

function sharedOf(minWidth: number, content: number | undefined): ColumnSizing {
  const need = Math.ceil(Math.max(minWidth, Math.min(content ?? 0, TEXT_MAX_NEED)));
  return { width: `minmax(${minWidth}px, ${need}fr)`, minWidth };
}

export function needsOf(
  descriptor: Descriptor,
  scope: ColumnScope,
  rows: readonly Row[],
): Record<string, number> {
  const prefix = entityPrefix(descriptor.name);
  const needs: Record<string, number> = {};
  for (const column of descriptor.ui?.columns ?? []) {
    if (column.type === 'status' && column.text_from) {
      const longest = rows.reduce(
        (most, row) => Math.max(most, statusWordWidthOf(ownWordOf(column, row) ?? '')),
        0,
      );
      needs[column.key] = Math.ceil(longest + STATUS_MARK_WIDTH + CELL_PADDING);
      continue;
    }
    if (column.type !== 'text' && column.type !== 'link' && column.type !== 'tags') {
      continue;
    }
    const value =
      column.type === 'tags'
        ? (row: Row) => compactOf(row[column.key])
        : textValueOf(column, prefix, scope.messages, scope.label?.bind(scope));
    const word = emptyWordOf(column, scope.messages) ?? '';
    const icon = hasIcon(column) ? CELL_ICON_SIZE + CELL_ICON_GAP : 0;
    let longest = icon;
    for (const row of rows) {
      const width =
        column.type === 'tags' && !joinsTags(scope)
          ? chipsWidthOf(row[column.key])
          : textWidthOf(shownOf(value?.(row)) || word);
      longest = Math.max(longest, width + (isNested(column, row) ? CELL_NEST_INDENT : icon));
    }
    needs[column.key] = Math.ceil(longest + CELL_PADDING);
  }
  return needs;
}

function joinsTags(scope: Pick<ColumnScope, 'dense' | 'narrow'>): boolean {
  return scope.dense === true || scope.narrow === true;
}

export function chipsWidthOf(value: unknown): number {
  if (!Array.isArray(value) || value.length === 0) {
    return 0;
  }
  let width = CHIP_GAP * (value.length - 1);
  for (const item of value) {
    width += textWidthOf(shownOf(item)) + CHIP_PADDING;
  }
  return width;
}

function shownOf(value: unknown): string {
  return value === null || value === undefined ? '' : String(value);
}

function contentWidthOf(descriptor: Descriptor, column: Column, scope: ColumnScope): number {
  const editing = column.edit ? EDIT_ALLOWANCE : 0;
  switch (column.type) {
    case 'date':
      return sampleWidthOf(scope.locale, DAY_FORMAT) + editing;
    case 'datetime':
      if (isRelative(column) && !hasAlternatives(column)) {
        return ageWidthOf(scope.locale) + editing;
      }
      return (
        sampleWidthOf(scope.locale, scope.dense === true ? SHORT_MOMENT_FORMAT : MOMENT_FORMAT) +
        editing
      );
    case 'status':
      return statusWidthOf(descriptor, column, scope.messages) + editing;
    case 'number':
      return NUMBER_LENGTH * LATIN_GLYPH_WIDTH + CELL_PADDING + editing;
    case 'toggle':
      return TOGGLE_WIDTH + CELL_PADDING;
    case 'boolean': {
      const words = flagWordsOf(descriptor, column, scope.messages);
      return words === null
        ? ICON_WIDTH + CELL_PADDING
        : STATUS_MARK_WIDTH +
            Math.max(statusWordWidthOf(words.yes), statusWordWidthOf(words.no)) +
            CELL_PADDING +
            editing;
    }
    case 'tag':
      return tagWidthOf(column) + editing;
    case 'bytes':
      return bytesWidthOf(scope) + editing;
    case 'text':
    case 'link':
    case 'tags':
      return TEXT_MIN_WIDTH;
  }
}

function tagWidthOf(column: Column): number {
  const values = new Set(Object.keys(column.hues ?? {}));
  const filter = column.filter ?? null;
  if (filter !== null && 'options' in filter) {
    for (const value of filter.options) {
      values.add(value);
    }
  }
  let longest = 0;
  for (const value of values) {
    longest = Math.max(longest, textWidthOf(value));
  }
  return Math.max(TAG_MIN_WIDTH, Math.ceil(longest) + TAG_PADDING) + CELL_PADDING;
}

function bytesWidthOf(scope: Pick<ColumnScope, 'messages' | 'locale'>): number {
  return (
    Math.max(...widestBytes().map((value) => textWidthOf(bytesText(value, scope)))) + CELL_PADDING
  );
}

function sampleWidthOf(locale: string, format: Intl.DateTimeFormatOptions): number {
  const formatter = dateFormatter(locale, { ...format, timeZone: UTC });
  let widest = 0;
  for (let month = 0; month < SAMPLE_MONTHS; month += 1) {
    widest = Math.max(widest, textWidthOf(formatter.format(Date.UTC(2026, month, 28, 23, 58))));
  }
  return widest + CELL_PADDING;
}

function ageWidthOf(locale: string): number {
  const widths = SAMPLE_AGES.map((age) => textWidthOf(relativeText(age * 1000, 0, locale)));
  return Math.max(...widths) + CELL_PADDING;
}

export function textWidthOf(text: string): number {
  let width = 0;
  for (const glyph of text) {
    if (WIDE_CYRILLIC.includes(glyph)) {
      width += WIDE_CYRILLIC_GLYPH_WIDTH;
    } else {
      width += CYRILLIC.test(glyph) ? CYRILLIC_GLYPH_WIDTH : LATIN_GLYPH_WIDTH;
    }
  }
  return width;
}

function statusWordWidthOf(word: string): number {
  return Math.max(textWidthOf(word), word.length * STATUS_GLYPH_WIDTH);
}

function statusWidthOf(descriptor: Descriptor, column: Column, messages: Messages): number {
  const prefix = `${entityPrefix(descriptor.name)}.${column.key}`;
  const values = new Set(Object.keys(column.map ?? {}));
  const filter = column.filter ?? null;
  if (filter !== null && 'options' in filter) {
    for (const value of filter.options) {
      values.add(value);
    }
  }
  let longest = values.size === 0 ? STATUS_DEFAULT_LENGTH * LATIN_GLYPH_WIDTH : 0;
  for (const value of values) {
    longest = Math.max(longest, statusWordWidthOf(lookup(messages, `${prefix}.${value}`) ?? value));
  }
  return STATUS_MARK_WIDTH + longest + CELL_PADDING;
}

function flagWordsOf(
  descriptor: Descriptor,
  column: Column,
  messages: Messages,
): { yes: string; no: string } | null {
  if (column.type !== 'boolean') {
    return null;
  }
  const prefix = `${entityPrefix(descriptor.name)}.${column.key}`;
  const yes = lookup(messages, `${prefix}.true`);
  const no = lookup(messages, `${prefix}.false`);
  return yes === undefined || no === undefined ? null : { yes, no };
}

function labelWidthOf(descriptor: Descriptor, column: Column, messages: Messages): number {
  const label = columnLabel(descriptor, column.key, messages);
  const sort = column.sortable ? SORT_ALLOWANCE : 0;
  const filter = column.filter ? FILTER_ALLOWANCE : 0;
  return textWidthOf(label) + CELL_PADDING + sort + filter;
}

export function wrapsOf(column: Column): boolean {
  if (column.type !== 'text' || column.edit || remoteOf(column) !== null) {
    return false;
  }
  return column.primary === true || (!column.sortable && !column.filter);
}

export function remoteOf(column: Column): string | null {
  const filter = column.filter ?? null;
  return column.type === 'text' && !column.edit && filter !== null && 'remote' in filter
    ? filter.remote
    : null;
}

export function blankColumnsOf(descriptor: Descriptor, rows: readonly Row[]): string[] {
  return (descriptor.ui?.columns ?? [])
    .filter((column) => column.message === true && !rows.some((row) => holdsText(row[column.key])))
    .map((column) => column.key);
}

function holdsText(value: unknown): boolean {
  return value !== null && value !== undefined && value !== '';
}

export function alsoHidden(chosen: string[] | null, more: readonly string[]): string[] | null {
  if (more.length === 0) {
    return chosen;
  }
  const taken = chosen ?? [];
  return [...taken, ...more.filter((key) => !taken.includes(key))];
}

export function hiddenInMaster(columns: readonly PhxColumn<Row>[]): string[] | null {
  const hidden = columns
    .filter((column) => !column.primary && column.type !== 'status')
    .map((column) => column.key);
  return hidden.length === columns.length ? null : hidden;
}

export function hiddenToFit(
  columns: readonly PhxColumn<Row>[],
  order: readonly string[] | null,
  width: number,
  service: number,
  kept: ReadonlySet<string>,
): string[] | null {
  if (width <= 0) {
    return null;
  }
  const declared = columns.map((column) => column.key);
  const shown = order === null ? declared : order.filter((key) => declared.includes(key));
  const byKey = new Map(columns.map((column) => [column.key, column] as const));
  let total = service;
  for (const key of shown) {
    total += byKey.get(key)?.minWidth ?? 0;
  }
  const hidden: string[] = [];
  for (let index = shown.length - 1; index >= 0 && total > width; index -= 1) {
    const column = byKey.get(shown[index]);
    if (
      column === undefined ||
      column.primary ||
      column.type === 'status' ||
      kept.has(column.key)
    ) {
      continue;
    }
    hidden.push(column.key);
    total -= column.minWidth ?? 0;
  }
  return hidden.length === 0 ? null : hidden;
}

export function compactOf(value: unknown): unknown {
  if (typeof value !== 'object' || value === null) {
    return value;
  }
  if (isBlank(value)) {
    return '';
  }
  if (Array.isArray(value) && value.every(isWord)) {
    return value.join(', ');
  }
  return JSON.stringify(value);
}

function isBlank(value: object): boolean {
  return Array.isArray(value) ? value.length === 0 : Object.keys(value).length === 0;
}

function isWord(item: unknown): item is string | number {
  return typeof item === 'string' || typeof item === 'number';
}

function textValueOf(
  column: Column,
  prefix: string,
  messages: Messages,
  label: ColumnScope['label'],
): ((row: Row) => unknown) | undefined {
  const filter = column.filter ?? null;
  const labelled = !column.edit && filter !== null && 'options' in filter;
  const remote = remoteOf(column);
  const wordsFrom = column.message === true ? column.words_from : null;
  return (row) => {
    const titled = wordsFrom ? titleWordsOf(row[wordsFrom], messages) : null;
    if (titled !== null) {
      return titled;
    }
    const value = row[column.key];
    if (labelled && typeof value === 'string') {
      return lookup(messages, `${prefix}.${column.key}.${value}`) ?? value;
    }
    if (remote !== null && typeof value === 'string' && value !== '') {
      return label?.(remote, value) ?? value;
    }
    if (column.message === true && typeof value === 'string') {
      return wordedOf(value, messages) ?? value;
    }
    return compactOf(value);
  };
}

export function titleWordsOf(title: unknown, messages: Messages): string | null {
  if (!isTaskTitle(title)) {
    return null;
  }
  const template = lookup(messages, title.key);
  if (template === undefined) {
    return null;
  }
  const filled = [...template.matchAll(PLACEHOLDERS)].every(([, name]) =>
    Object.hasOwn(title.params, name),
  );
  return filled ? format(template, title.params) : null;
}

function isTaskTitle(value: unknown): value is TaskTitle {
  if (!isObject(value)) {
    return false;
  }
  const { key, params } = value;
  return typeof key === 'string' && isObject(params) && Object.values(params).every(isWord);
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function wordedOf(value: string, messages: Messages): string | null {
  const whole =
    templateOf(value, messages) ??
    (MESSAGE_KEY.test(value) ? ownText(messages, `${value}${TITLE_SUFFIX}`) : undefined);
  if (whole !== undefined) {
    return filledOf(whole, {}, null);
  }
  const at = value.indexOf(REASON);
  if (at < 0) {
    return null;
  }
  const head = value.slice(0, at);
  const rest = value.slice(at + REASON.length);
  if (Object.hasOwn(ERROR_CODES, head)) {
    const parts = errorPartsOf(rest);
    const template = parts === null ? undefined : templateOf(parts.key, messages);
    return parts === null || template === undefined ? null : filledOf(template, parts.params, null);
  }
  const template = templateOf(head, messages);
  return template === undefined ? null : filledOf(template, {}, rest === '' ? null : rest);
}

function templateOf(key: string, messages: Messages): string | undefined {
  return MESSAGE_KEY.test(key) ? lookup(messages, key) : undefined;
}

function errorPartsOf(rest: string): { key: string; params: Record<string, unknown> } | null {
  const space = rest.indexOf(' ');
  const key = space < 0 ? rest : rest.slice(0, space);
  const json = (space < 0 ? '' : rest.slice(space + 1)).replace(ERROR_FIELD, '');
  if (json === '') {
    return { key, params: {} };
  }
  const params = json.startsWith('{') ? objectOf(json) : null;
  return params === null ? null : { key, params };
}

function objectOf(json: string): Record<string, unknown> | null {
  try {
    return JSON.parse(json) as Record<string, unknown>;
  } catch {
    return null;
  }
}

function filledOf(
  template: string,
  params: Record<string, unknown>,
  reason: string | null,
): string | null {
  const places = [...template.matchAll(PLACEHOLDERS)];
  if (reason !== null && places.length === 1) {
    const [place] = places;
    return `${template.slice(0, place.index)}${reason}${template.slice(place.index + place[0].length)}`;
  }
  const unfilled = places.find((place) => !Object.hasOwn(params, place[1]));
  let text: string;
  if (unfilled === undefined) {
    text = format(template, params);
  } else {
    const before = template.slice(0, unfilled.index);
    const cut = Math.max(...CUTS.map((mark) => before.lastIndexOf(mark)));
    if (cut < 0) {
      return null;
    }
    text = format(before.slice(0, cut), params);
    if (text.trim().split(/\s+/).length < WORDS_KEPT) {
      return null;
    }
  }
  return reason === null ? text : `${text}${REASON}${reason}`;
}

export function cellEditOf(
  column: Column,
  prefix: string,
  messages: Messages,
): PhxColumnEdit | null {
  if (!column.edit || !CELL_EDIT_TYPES.includes(column.type)) {
    return null;
  }
  if (column.type !== 'status') {
    return {};
  }
  const values = new Set<string>();
  const filter = column.filter ?? null;
  if (filter !== null && 'options' in filter) {
    for (const value of filter.options) {
      values.add(value);
    }
  }
  for (const value of Object.keys(column.map ?? {})) {
    values.add(value);
  }
  return {
    options: [...values].map((value) => staticOption(prefix, column.key, value, messages)),
  };
}

export function totalsOf(
  descriptor: Descriptor,
  totals: Record<string, unknown> | null,
  scope: Pick<ColumnScope, 'messages' | 'locale'>,
): ColumnTotal[] {
  if (totals === null) {
    return [];
  }
  const found: ColumnTotal[] = [];
  for (const column of descriptor.ui?.columns ?? []) {
    if (!column.total || !Object.hasOwn(totals, column.key)) {
      continue;
    }
    found.push({
      key: column.key,
      label: columnLabel(descriptor, column.key, scope.messages),
      value:
        column.type === 'bytes' && column.total !== 'count'
          ? bytesText(totals[column.key], scope)
          : formatTotal(totals[column.key], scope.locale),
    });
  }
  return found;
}

function ownWordOf(column: Column, row: Row): string | null {
  const word = column.text_from ? row[column.text_from] : null;
  return typeof word === 'string' && word !== '' ? word : null;
}

export function statusOf(
  value: unknown,
  map: Readonly<Record<string, Tone>>,
  valuePrefix: string,
  messages: Messages,
): PhxStatusValue {
  if (value === null || value === undefined || value === '') {
    return { status: NO_STATUS, label: '' };
  }
  const text = String(value);
  const tone = Object.hasOwn(map, text) ? map[text] : null;
  return {
    status: tone === null ? 'default' : TONES[tone],
    label: lookup(messages, `${valuePrefix}.${text}`) ?? text,
  };
}

export function flagOf(value: unknown, messages: Messages): PhxIconValue | null {
  if (typeof value !== 'boolean') {
    return null;
  }
  return value
    ? { icon: 'check', color: 'success', label: lookup(messages, TRUE_KEY) ?? TRUE_KEY }
    : { icon: 'minus', color: 'muted', label: lookup(messages, FALSE_KEY) ?? FALSE_KEY };
}

function staticOption(
  prefix: string,
  key: string,
  value: string,
  messages: Messages,
): PhxColumnFilterOption {
  return { value, label: lookup(messages, `${prefix}.${key}.${value}`) ?? value };
}

function remoteOption(choice: Choice): PhxColumnFilterOption {
  return { value: choice.value, label: choice.label };
}

function formatTotal(value: unknown, locale: string): string {
  if (typeof value === 'number') {
    try {
      return numberFormatter(locale).format(value);
    } catch {
      return String(value);
    }
  }
  return value === null || value === undefined ? '' : String(value);
}
