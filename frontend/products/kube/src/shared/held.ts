import { computed, linkedSignal, type Signal, type WritableSignal } from '@angular/core';
import type { Refusal } from '../object/object';

export interface Refusable {
  refusal: Refusal | null;
}

export function keptPage<T extends Refusable>(
  read: Signal<T | null>,
  unsaved: () => boolean = () => false,
): WritableSignal<T | null> {
  return linkedSignal<T | null, T | null>({
    source: () => read(),
    computation: (next, previous) => {
      const held = previous?.value ?? null;
      if (held === null || held.refusal !== null || (next !== null && next.refusal === null)) {
        return next;
      }
      return next?.refusal?.reason === 'silent' || unsaved() ? held : next;
    },
  });
}

export function lostRefusal<T extends Refusable>(
  page: Signal<T | null>,
  read: Signal<T | null>,
): Signal<Refusal | null> {
  return computed(() => {
    const next = read();
    return page()?.refusal === null ? (next?.refusal ?? null) : null;
  });
}
