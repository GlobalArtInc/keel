import type { PhxColumn, PhxStatusValue } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';

export const DOT_WIDTH = 24;

export function withDot(columns: readonly PhxColumn<Row>[]): PhxColumn<Row>[] {
  const [first, ...rest] = columns;
  if (first === undefined || first.type !== 'status' || first.value === undefined) {
    return [...columns];
  }
  const read = first.value;
  return [
    {
      ...first,
      label: '',
      sortable: false,
      filterable: false,
      width: DOT_WIDTH,
      minWidth: DOT_WIDTH,
      value: (row) => ({ status: (read(row) as PhxStatusValue).status, label: '' }),
    },
    ...rest,
  ];
}
