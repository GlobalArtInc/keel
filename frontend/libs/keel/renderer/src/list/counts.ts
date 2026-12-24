import type { KeelClient } from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import { catchError, forkJoin, map, of, take, type Observable } from 'rxjs';

export type ButtonCounts = ReadonlyMap<string, number | null>;

export const NO_COUNTS: ButtonCounts = new Map();

export function countsOf(client: KeelClient, funcs: readonly string[]): Observable<ButtonCounts> {
  return forkJoin(
    funcs.map((func) =>
      client.call<unknown>(func, {}).pipe(
        take(1),
        map(countIn),
        catchError(() => of(null)),
        map((count) => [func, count] as const),
      ),
    ),
  ).pipe(map((entries) => new Map(entries)));
}

function countIn(envelope: Envelope<unknown>): number | null {
  const count = envelope.ok && isObject(envelope.data) ? envelope.data['count'] : null;
  return typeof count === 'number' && Number.isFinite(count) ? count : null;
}
