import { Injectable, inject, signal, untracked } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelBoot, KeelCallError, KeelClient, KeelEvents } from '@globalart/keel/client';
import { OPTIONS_LIMIT, optionsQuery, unreachable, type OptionsScope } from '@globalart/keel/forms';
import type { Choice, Choices, Envelope } from '@globalart/keel/meta';
import { invalidations } from '@globalart/keel/renderer';
import { firstValueFrom } from 'rxjs';
import type { ChoiceList } from './product-menu';

export const CHOICE_PAGES = 10;

export interface ChoiceQuery {
  search: string;
  scope: OptionsScope;
  limit: number;
}

export interface ReadList extends ChoiceList {
  total: number | null;
}

const EVERY_CHOICE: ChoiceQuery = { search: '', scope: {}, limit: OPTIONS_LIMIT };

function entityMask(func: string): string {
  return `${func.slice(0, func.lastIndexOf('.'))}.*`;
}

export async function readChoices(
  client: KeelClient,
  func: string,
  { search, scope, limit }: ChoiceQuery = EVERY_CHOICE,
): Promise<ReadList> {
  const choices: Choice[] = [];
  let total: number | null = null;
  let cursor: string | null = null;
  for (let page = 0; page < CHOICE_PAGES; page++) {
    const envelope: Envelope<Choices> = await firstValueFrom(
      client.call<Choices>(func, { ...optionsQuery(search, scope, cursor), limit }),
    );
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    choices.push(...envelope.data.data);
    total = envelope.data.total ?? total;
    const last: Choice | undefined = envelope.data.data.at(-1);
    if (!envelope.data.more || last === undefined) {
      return { choices, complete: true, failure: null, total };
    }
    cursor = last.value;
  }
  return { choices, complete: false, failure: null, total };
}

@Injectable()
export class KeelProductChoices {
  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly events = inject(KeelEvents);
  private readonly held = signal<ReadonlyMap<string, ChoiceList>>(new Map());
  private readonly pending = new Map<string, Promise<ChoiceList>>();
  private readonly turns = new Map<string, number>();
  private readonly funcs = new Set<string>();

  constructor() {
    invalidations(this.events.dataInvalidate$, () => [...this.funcs].map(entityMask))
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.funcs.forEach((func) => void this.read(func)));
  }

  of(func: string): ChoiceList | null {
    return this.held().get(this.keyOf(func)) ?? null;
  }

  first(func: string): Promise<ChoiceList> {
    const held = untracked(() => this.of(func));
    const pending = this.pending.get(untracked(() => this.keyOf(func)));
    if (pending !== undefined) {
      return pending;
    }
    return held !== null && held.failure === null ? Promise.resolve(held) : this.read(func);
  }

  read(func: string): Promise<ChoiceList> {
    const key = untracked(() => this.keyOf(func));
    const turn = (this.turns.get(key) ?? 0) + 1;
    this.turns.set(key, turn);
    this.funcs.add(func);
    const reading = untracked(() => readChoices(this.client, func))
      .catch((error: unknown): ChoiceList => ({
        choices: untracked(this.held).get(key)?.choices ?? [],
        complete: false,
        failure: error instanceof KeelCallError ? error.error : unreachable(error),
      }))
      .then((list) => {
        if (this.turns.get(key) !== turn) {
          return this.pending.get(key) ?? untracked(this.held).get(key) ?? list;
        }
        this.pending.delete(key);
        this.held.update((held) => new Map(held).set(key, list));
        return list;
      });
    this.pending.set(key, reading);
    return reading;
  }

  private keyOf(func: string): string {
    return `${this.boot.principal()?.id ?? ''}|${func}`;
  }
}
