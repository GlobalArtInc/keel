import { lookup, type Column, type Messages } from '@globalart/keel/meta';
import type { PhxColumnFilter } from '@globalart/phoenix-ui';
import type { ChipColumn } from './chips';
import { offeredFilter } from './scope';

export interface PinnedPill {
  key: string;
  label: string;
  words: string;
}

export function pillsOf(
  declared: readonly Column[],
  columns: readonly ChipColumn[],
  filters: readonly PhxColumnFilter[],
  messages: Messages,
  params: Readonly<Record<string, unknown>>,
): PinnedPill[] {
  return declared.flatMap((column) => {
    const empty = column.pinned ?? null;
    const shown = columns.find((candidate) => candidate.key === column.key);
    if (empty === null || offeredFilter(column, params) === null || shown === undefined) {
      return [];
    }
    const chosen = filters.find((filter) => filter.key === column.key)?.value ?? [];
    const values: readonly string[] = Array.isArray(chosen) ? chosen : [chosen];
    const [first, ...rest] = values.map(
      (value) => shown.filterOptions?.find((option) => option.value === value)?.label ?? value,
    );
    let words = lookup(messages, empty) ?? empty;
    if (first !== undefined) {
      words = rest.length === 0 ? first : `${first} +${rest.length}`;
    }
    return [{ key: column.key, label: shown.label, words }];
  });
}
