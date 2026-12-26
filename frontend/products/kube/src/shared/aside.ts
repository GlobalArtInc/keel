import { effect, inject, untracked } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KeelAside } from '@globalart/keel/renderer';
import { OBJECT_KEYS } from '../object/object';

export interface Telling {
  about?(name: string, kind: string): void;
}

export type Aside = KeelAside & Telling;

export interface AsideSubject {
  name: string;
  kind: string;
  namespace: string | null;
}

export function injectAside(): Aside | null {
  return inject(KeelAside, { optional: true });
}

export function injectAsideAbout(read: () => AsideSubject | null): void {
  const aside = injectAside();
  if (aside === null) {
    return;
  }
  const i18n = inject(KeelI18n);
  effect(() => {
    const subject = read();
    if (subject === null) {
      return;
    }
    const { name, kind, namespace } = subject;
    const told = namespace === null ? kind : i18n.t(OBJECT_KEYS.kindIn, { kind, namespace });
    untracked(() => aside.about?.(name, told));
  });
}
