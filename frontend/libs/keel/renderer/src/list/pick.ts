export interface RowPickRequest<K> {
  key: K;
  shown: readonly K[];
  selection: ReadonlySet<K>;
  anchor: K | null;
  toggle: boolean;
  range: boolean;
  fixed: (key: K) => boolean;
}

export interface RowPick<K> {
  selection: Set<K>;
  anchor: K | null;
}

export function pickRows<K>(request: RowPickRequest<K>): RowPick<K> {
  const { key, shown, selection, anchor, toggle, range, fixed } = request;
  const from = range && anchor !== null ? shown.indexOf(anchor) : -1;
  const to = shown.indexOf(key);
  if (from >= 0 && to >= 0) {
    const between = shown.slice(Math.min(from, to), Math.max(from, to) + 1);
    return { selection: new Set(between.filter((other) => !fixed(other))), anchor };
  }
  if (fixed(key)) {
    return { selection: new Set(selection), anchor };
  }
  if (!toggle) {
    return { selection: new Set([key]), anchor: key };
  }
  const next = new Set(selection);
  if (next.delete(key)) {
    return { selection: next, anchor };
  }
  next.add(key);
  return { selection: next, anchor: key };
}
