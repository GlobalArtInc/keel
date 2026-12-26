import type { Scope } from '@globalart/keel/client';
import type { Column, ColumnFilter } from '@globalart/keel/meta';

export const SEARCH_PARAM = 'search';

export function searchOf(params: Record<string, unknown>): string {
  const search = params[SEARCH_PARAM];
  return typeof search === 'string' ? search : '';
}

export function scopeOf(params: Record<string, unknown>): Scope {
  const scope: Scope = {};
  for (const [name, value] of Object.entries(params)) {
    if (name !== SEARCH_PARAM) {
      scope[name] = value;
    }
  }
  return scope;
}

export function offeredFilter(
  column: Column,
  params: Readonly<Record<string, unknown>> | undefined,
): ColumnFilter | null {
  const filter = column.filter ?? null;
  const param = filter?.unless ?? null;
  if (param === null) {
    return filter;
  }
  const chosen = params?.[param] ?? '';
  return chosen === '' ? filter : null;
}
