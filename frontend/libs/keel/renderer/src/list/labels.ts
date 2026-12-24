import { signal } from '@angular/core';
import type { KeelClient } from '@globalart/keel/client';
import type { Choice, Choices, Column, Descriptor, OptionsQuery } from '@globalart/keel/meta';
import { Subject, takeUntil } from 'rxjs';
import type { Row } from '../action/runner';
import { remoteOf } from '../columns';

export const LABELS_BATCH = 100;

export type LabelAnswers = ReadonlyMap<string, ReadonlyMap<string, string>>;

export function answersOf(labels: Readonly<Record<string, readonly Choice[]>>): LabelAnswers {
  return new Map(
    Object.entries(labels).map(([func, choices]) => [
      func,
      new Map(choices.map((choice) => [choice.value, choice.label])),
    ]),
  );
}

export function remoteColumnsOf(descriptor: Descriptor): Column[] {
  return (descriptor.ui?.columns ?? []).filter((column) => remoteOf(column) !== null);
}

export function valuesOf(columns: readonly Column[], rows: readonly Row[]): Map<string, string[]> {
  const found = new Map<string, Set<string>>();
  for (const column of columns) {
    const func = remoteOf(column);
    if (func === null) {
      continue;
    }
    const values = found.get(func) ?? new Set<string>();
    for (const row of rows) {
      const value = row[column.key];
      if (typeof value === 'string' && value !== '') {
        values.add(value);
      }
    }
    found.set(func, values);
  }
  return new Map([...found].map(([func, values]) => [func, [...values]]));
}

export function valuesQuery(
  values: readonly string[],
  scope: Record<string, unknown>,
): OptionsQuery {
  const query: OptionsQuery = { values: [...values] };
  if (Object.keys(scope).length > 0) {
    query.scope = scope;
  }
  return query;
}

export class RemoteLabels {
  private readonly held = signal<ReadonlyMap<string, string>>(new Map());
  private readonly asked = new Set<string>();
  private readonly closed = new Subject<void>();

  readonly labels = this.held.asReadonly();

  constructor(
    private readonly client: KeelClient,
    readonly func: string,
    private readonly scope: Record<string, unknown>,
  ) {}

  want(values: readonly string[]): void {
    const fresh = values.filter((value) => !this.asked.has(value));
    for (const value of fresh) {
      this.asked.add(value);
    }
    for (let start = 0; start < fresh.length; start += LABELS_BATCH) {
      this.ask(fresh.slice(start, start + LABELS_BATCH));
    }
  }

  destroy(): void {
    this.closed.next();
    this.closed.complete();
  }

  private ask(batch: readonly string[]): void {
    const asked = new Set(batch);
    this.client
      .call<Choices>(this.func, valuesQuery(batch, this.scope))
      .pipe(takeUntil(this.closed))
      .subscribe({
        next: (envelope) => {
          if (!envelope.ok) {
            return;
          }
          const next = new Map(this.held());
          for (const choice of envelope.data.data) {
            if (asked.has(choice.value) && choice.label !== '') {
              next.set(choice.value, choice.label);
            }
          }
          this.held.set(next);
        },
        error: () => undefined,
      });
  }
}
