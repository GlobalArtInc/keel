import type { Descriptor } from '@globalart/keel/meta';
import type { PhxColumn, PhxStatusValue } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import { NO_STATUS, TONES } from '../columns';

export const CARD_STATE_KEY = '__state';
export const LONG_WORD_LENGTH = 48;

const STATE_COLUMN = 'state';

const SPACES = /(\s+)/;

export function partsOf(value: unknown): string[] {
  return String(value ?? '')
    .split(SPACES)
    .filter((part) => part !== '')
    .map((part) => (part.trim() === '' ? ' ' : part));
}

export function stateColumnOf(
  descriptor: Descriptor,
  columns: readonly PhxColumn<Row>[],
  hidden: readonly string[] | null,
): PhxColumn<Row> | null {
  const statuses = (descriptor.ui?.columns ?? []).filter((column) => column.type === 'status');
  if (statuses.some((column) => column.beside === true)) {
    return null;
  }
  const key = (statuses.find((column) => column.key === STATE_COLUMN) ?? statuses[0])?.key;
  const shown = columns.filter((column) => !hidden?.includes(column.key));
  const head = shown.find((column) => column.primary) ?? shown[0];
  return shown.find((column) => column.key === key && column !== head) ?? null;
}

export function stateOf(column: PhxColumn<Row> | null, row: Row): PhxStatusValue | null {
  const state = column?.value?.(row) as PhxStatusValue | undefined;
  if (state === undefined || state.status === NO_STATUS || !state.label) {
    return null;
  }
  return column?.key === STATE_COLUMN || state.status !== TONES.neutral ? state : null;
}
