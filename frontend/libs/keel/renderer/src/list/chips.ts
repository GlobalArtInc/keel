import type { PhxColumn, PhxColumnFilter, PhxFilterChip } from '@globalart/phoenix-ui';

export type ChipColumn = Pick<PhxColumn, 'key' | 'label' | 'filterOptions'>;

export interface ChipOptions {
  separator: string;
}

export type NameOf = (key: string, value: string) => string | null;

export function namedColumns(
  columns: readonly ChipColumn[],
  filters: readonly PhxColumnFilter[],
  nameOf: NameOf,
): ChipColumn[] {
  return columns.map((column) => {
    const chosen = filters.find((filter) => filter.key === column.key)?.value ?? [];
    const options = column.filterOptions ?? [];
    const missing = [chosen].flat().flatMap((value) => {
      const listed = options.some((option) => option.value === value);
      const label = listed ? null : nameOf(column.key, value);
      return label === null ? [] : [{ value, label }];
    });
    return { key: column.key, label: column.label, filterOptions: [...options, ...missing] };
  });
}

export function chipsOf(
  columns: readonly ChipColumn[],
  filters: readonly PhxColumnFilter[],
  options: ChipOptions,
): PhxFilterChip[] {
  return filters.map((filter) => {
    const column = columns.find((candidate) => candidate.key === filter.key);
    const values = Array.isArray(filter.value) ? filter.value : [filter.value];
    const names = values.map(
      (value) => column?.filterOptions?.find((option) => option.value === value)?.label ?? value,
    );
    return {
      key: filter.key,
      label: column?.label ?? filter.key,
      value: names.join(options.separator),
    };
  });
}
