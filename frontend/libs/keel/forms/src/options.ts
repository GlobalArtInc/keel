import { computed, signal, type Signal } from '@angular/core';
import type { KeelClient } from '@globalart/keel/client';
import type { CallError, Choice, Choices, OptionsQuery } from '@globalart/keel/meta';
import { PHX_ICON_NAMES, type PhxIconName, type PhxSelectOption } from '@globalart/phoenix-ui';
import type { Subscription } from 'rxjs';
import { unreachable } from './submit';

export const OPTIONS_LIMIT = 20;

export type OptionsScope = Record<string, unknown>;

export function optionsQuery(
  search: string,
  scope: OptionsScope,
  cursor: string | null = null,
): OptionsQuery {
  const query: OptionsQuery = { limit: OPTIONS_LIMIT };
  if (search !== '') {
    query.search = search;
  }
  if (Object.keys(scope).length > 0) {
    query.scope = scope;
  }
  if (cursor !== null) {
    query.cursor = cursor;
  }
  return query;
}

export function isIconName(value: unknown): value is PhxIconName {
  return typeof value === 'string' && (PHX_ICON_NAMES as readonly string[]).includes(value);
}

export function toSelectOption(choice: Choice): PhxSelectOption<string> {
  const option: PhxSelectOption<string> = { value: choice.value, label: choice.label };
  if (choice.hint) {
    option.hint = choice.hint;
  }
  if (isIconName(choice.icon)) {
    option.icon = choice.icon;
  }
  if (choice.group) {
    option.group = choice.group;
  }
  return option;
}

function withPicked(held: readonly Choice[], picked: readonly Choice[]): Choice[] {
  const values = new Set(held.map((choice) => choice.value));
  return [...held, ...picked.filter((choice) => !values.has(choice.value))];
}

function matching(choices: readonly Choice[], query: string): readonly Choice[] {
  const wanted = query.trim().toLowerCase();
  return choices.filter((choice) => choice.label.toLowerCase().includes(wanted));
}

export class RemoteOptions {
  private readonly held = signal<readonly Choice[]>([]);
  private readonly picked = signal<readonly Choice[]>([]);
  private readonly narrowed = signal<readonly Choice[] | null>(null);
  private readonly busy = signal(false);
  private readonly rest = signal(false);
  private readonly failed = signal<CallError | null>(null);
  private readonly asked = new Set<string>();
  private query = '';
  private pending: Subscription | null = null;
  private lookups: Subscription[] = [];

  readonly choices = this.held.asReadonly();
  readonly loading = this.busy.asReadonly();
  readonly more = this.rest.asReadonly();
  readonly failure = this.failed.asReadonly();
  readonly options: Signal<PhxSelectOption<string>[]> = computed(() =>
    (this.narrowed() === null ? withPicked(this.held(), this.picked()) : this.held()).map(
      toSelectOption,
    ),
  );

  constructor(
    private readonly client: KeelClient,
    readonly func: string,
    private readonly scope: OptionsScope,
  ) {}

  search(query: string): void {
    this.query = query;
    this.refresh();
  }

  ensure(query = this.query): void {
    const answered = this.failed() === null && (this.busy() || this.held().length > 0);
    if (query !== this.query || !answered) {
      this.search(query);
    }
  }

  loadMore(): void {
    if (!this.rest() || this.busy()) {
      return;
    }
    const last = this.held().at(-1);
    this.fetch(last === undefined ? null : last.value);
  }

  refresh(): void {
    const narrowed = this.narrowed();
    if (narrowed === null) {
      this.fetch(null);
    } else {
      this.held.set(matching(narrowed, this.query));
    }
  }

  replace(choices: readonly Choice[]): void {
    this.cancel();
    this.rest.set(false);
    this.failed.set(null);
    this.narrowed.set([...choices]);
    this.refresh();
  }

  resolve(value: string): void {
    if (this.asked.has(value) || this.held().some((choice) => choice.value === value)) {
      return;
    }
    this.asked.add(value);
    this.lookups.push(
      this.client
        .call<Choices>(this.func, { ...optionsQuery(value, this.scope), values: [value] })
        .subscribe({
          next: (envelope) => {
            const found = envelope.ok
              ? envelope.data.data.find((choice) => choice.value === value)
              : undefined;
            if (found !== undefined) {
              this.picked.update((picked) => [...picked, found]);
            }
          },
          error: () => undefined,
        }),
    );
  }

  keep(value: string): void {
    const held = this.held().find((choice) => choice.value === value);
    if (held === undefined) {
      this.resolve(value);
      return;
    }
    if (!this.picked().some((choice) => choice.value === value)) {
      this.picked.update((picked) => [...picked, held]);
    }
  }

  destroy(): void {
    this.cancel();
    for (const lookup of this.lookups) {
      lookup.unsubscribe();
    }
    this.lookups = [];
  }

  private fetch(cursor: string | null): void {
    this.cancel();
    this.busy.set(true);
    this.failed.set(null);
    this.pending = this.client
      .call<Choices>(this.func, optionsQuery(this.query, this.scope, cursor))
      .subscribe({
        next: (envelope) => {
          if (!envelope.ok) {
            this.failed.set(envelope.error);
            return;
          }
          this.held.set(
            cursor === null ? envelope.data.data : [...this.held(), ...envelope.data.data],
          );
          this.rest.set(envelope.data.more);
        },
        error: (error: unknown) => {
          this.failed.set(unreachable(error));
          this.busy.set(false);
          this.pending = null;
        },
        complete: () => {
          this.busy.set(false);
          this.pending = null;
        },
      });
  }

  private cancel(): void {
    if (this.pending !== null) {
      this.pending.unsubscribe();
      this.pending = null;
    }
    this.busy.set(false);
  }
}
