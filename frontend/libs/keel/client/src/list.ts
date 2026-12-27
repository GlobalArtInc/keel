import { inject, signal, type Signal } from '@angular/core';
import type { ListQuery, Notice, Page, PageColumns } from '@globalart/keel/meta';
import type { PhxDataTableFetch, PhxDataTableQuery } from '@globalart/phoenix-ui';
import { map, tap } from 'rxjs';
import { KeelCallError, KeelClient } from './client';

export type Totals = Record<string, unknown>;

export type Scope = Record<string, unknown>;

export interface KeelListSignals {
  totals: Signal<Totals | null>;
  heading: Signal<string | null>;
  notes: Signal<readonly string[]>;
  footer: Signal<string | null>;
  total: Signal<number | null>;
  notice: Signal<Notice | null>;
  columns: Signal<PageColumns | null>;
}

export type KeelListFetch<Row> = PhxDataTableFetch<Row> & KeelListSignals;

export function toListQuery(query: PhxDataTableQuery, scope?: Scope): ListQuery {
  const body: ListQuery = { page: query.page, pageSize: query.pageSize };
  if (query.search !== '') {
    body.search = query.search;
  }
  if (query.sort !== null) {
    body.sort = { key: query.sort.key, dir: query.sort.dir };
  }
  if (query.filters.length > 0) {
    body.filters = query.filters.map(({ key, value }) => ({ key, value }));
  }
  if (scope !== undefined && Object.keys(scope).length > 0) {
    body.scope = scope;
  }
  return body;
}

function sameColumns(left: PageColumns | null, right: PageColumns | null): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

export function listFetch<Row>(
  func: string,
  scope?: Scope,
  client: KeelClient = inject(KeelClient),
): KeelListFetch<Row> {
  const totals = signal<Totals | null>(null);
  const heading = signal<string | null>(null);
  const notes = signal<readonly string[]>([]);
  const footer = signal<string | null>(null);
  const total = signal<number | null>(null);
  const notice = signal<Notice | null>(null);
  const columns = signal<PageColumns | null>(null, { equal: sameColumns });
  let columnsQuery: string | null = null;
  const fetch: PhxDataTableFetch<Row> = (query) =>
    client.call<Page<Row>>(func, toListQuery(query, scope)).pipe(
      map((envelope) => {
        if (!envelope.ok) {
          throw new KeelCallError(envelope.error);
        }
        totals.set(envelope.data.totals ?? null);
        heading.set(envelope.data.heading ?? null);
        notes.set(envelope.data.notes ?? []);
        footer.set(envelope.data.footer ?? null);
        total.set(envelope.data.total);
        notice.set(envelope.data.notice ?? null);
        const asked = JSON.stringify([query.search, query.sort, query.filters]);
        if (query.page === 1 || asked !== columnsQuery) {
          columnsQuery = asked;
          const brought = envelope.data.columns ?? null;
          columns.set(brought !== null && brought.items.length > 0 ? brought : null);
        }
        return { data: envelope.data.data, total: envelope.data.total };
      }),
      tap({ error: () => notice.set(null) }),
    );
  return Object.assign(fetch, {
    totals: totals.asReadonly(),
    heading: heading.asReadonly(),
    notes: notes.asReadonly(),
    footer: footer.asReadonly(),
    total: total.asReadonly(),
    notice: notice.asReadonly(),
    columns: columns.asReadonly(),
  });
}
