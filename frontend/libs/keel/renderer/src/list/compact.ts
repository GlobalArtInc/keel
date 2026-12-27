import type { Choice, Descriptor, Page } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import { MOMENT_FORMAT, emptyWordOf, type ColumnScope } from '../columns';
import { usableZone } from '../intl';
import type { Row } from '../action/runner';
import { bytesText } from './bytes';
import { hasIcon, iconKindOf } from './dressed';
import { isRelative } from './relative';

export type CompactKind = 'text' | 'number' | 'moment' | 'relative' | 'status' | 'icon' | 'tag';

export interface CompactData {
  page: Page;
  labels: Readonly<Record<string, readonly Choice[]>>;
}

export interface CompactColumn {
  key: string;
  label: string;
  kind: CompactKind;
  read: (row: Row) => unknown;
  locale: string;
  format: Intl.DateTimeFormatOptions;
  full: Intl.DateTimeFormatOptions;
  tags: readonly CompactColumn[];
  title?: (row: Row) => string;
  empty?: string;
  icon?: (row: Row) => string | null;
}

export interface CompactStage {
  dots: boolean;
  stack: boolean;
  short: boolean;
  dropped: readonly string[];
}

export function compactColumnsOf(
  columns: readonly PhxColumn<Row>[],
  descriptor: Descriptor,
  scope: Pick<ColumnScope, 'messages' | 'zone' | 'locale'>,
): CompactColumn[] {
  const wire = new Map((descriptor.ui?.columns ?? []).map((column) => [column.key, column]));
  const made: CompactColumn[] = columns.map((column) => {
    const source = wire.get(column.key);
    const key = column.key;
    const zone = usableZone(scope.zone);
    const locale = column.locale ?? scope.locale;
    const format = { ...(column.dateFormat ?? MOMENT_FORMAT) };
    const bytes = source?.type === 'bytes';
    let kind: CompactKind = 'text';
    if (source?.type === 'tag') {
      kind = 'tag';
    } else if (source !== undefined && isRelative(source)) {
      kind = 'relative';
    } else if (column.type === 'date') {
      kind = 'moment';
    } else if (column.type === 'status') {
      kind = 'status';
    } else if (column.type === 'icon') {
      kind = 'icon';
    } else if (column.type === 'number') {
      kind = 'number';
    }
    const read = column.value ?? ((row: Row) => row[key]);
    const empty = source === undefined ? null : emptyWordOf(source, scope.messages);
    const icon =
      source !== undefined && source.primary === true && hasIcon(source)
        ? (row: Row) => iconKindOf(source, row)
        : null;
    return {
      key,
      label: column.label,
      kind,
      read: bytes ? (row: Row) => bytesText(row[key], { messages: scope.messages, locale }) : read,
      locale,
      format: kind === 'relative' ? { ...MOMENT_FORMAT, timeZone: zone } : format,
      full: { ...MOMENT_FORMAT, timeZone: zone },
      tags: [],
      ...(bytes ? { title: (row: Row) => String(row[key] ?? '') } : {}),
      ...(empty === null ? {} : { empty }),
      ...(icon === null ? {} : { icon }),
    };
  });
  return attachTags(made);
}

export function attachTags(columns: readonly CompactColumn[]): CompactColumn[] {
  const kept: CompactColumn[] = [];
  for (const column of columns) {
    const host = kept.at(-1);
    if (column.kind === 'tag' && host !== undefined && host.kind !== 'tag') {
      kept[kept.length - 1] = { ...host, tags: [...host.tags, column] };
    } else {
      kept.push(column);
    }
  }
  return kept;
}

export function restOf(columns: readonly CompactColumn[]): string | null {
  const found = columns.find((column) => column.kind === 'text') ?? columns[0];
  return found?.key ?? null;
}

export function stagesOf(columns: readonly CompactColumn[], dotFirst: boolean): CompactStage[] {
  let state: CompactStage = { dots: false, stack: false, short: false, dropped: [] };
  const stages: CompactStage[] = [state];
  const dots = columns.some(
    (column, index) => column.kind === 'status' && !(dotFirst && index === 0),
  );
  const stack = columns.some((column) => column.tags.length > 0);
  if (dots || stack) {
    state = { ...state, dots, stack };
    stages.push(state);
  }
  if (columns.some((column) => column.kind === 'moment')) {
    state = { ...state, short: true };
    stages.push(state);
  }
  const droppable = columns
    .filter((column, index) => index > 0 && column.kind !== 'status')
    .map((column) => column.key)
    .reverse();
  const dropped: string[] = [];
  for (const key of droppable) {
    dropped.push(key);
    stages.push({ ...state, dropped: [...dropped] });
  }
  return stages;
}
