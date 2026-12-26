const ROW_KEY = Symbol('keel.list.row');

export interface ListRow {
  [ROW_KEY]?: number;
  [name: string]: unknown;
}

let rowSeq = 0;

export function listRowKey(row: ListRow): number {
  return (row[ROW_KEY] ??= ++rowSeq);
}
