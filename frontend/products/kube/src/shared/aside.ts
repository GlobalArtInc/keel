import { effect, inject, untracked } from '@angular/core';
import { KeelAside } from '@globalart/keel/renderer';

export interface AsideSubject {
  name: string;
  kind: string;
  namespace: string | null;
  cluster: string | null;
}

export function injectAside(): KeelAside | null {
  return inject(KeelAside, { optional: true });
}

export function injectAsideAbout(read: () => AsideSubject | null): void {
  const aside = injectAside();
  if (aside === null) {
    return;
  }
  effect(() => {
    const subject = read();
    if (subject === null) {
      return;
    }
    const { name, kind, namespace, cluster } = subject;
    const told = [kind, namespace, cluster].filter((part) => !!part).join(' · ');
    untracked(() => aside.about?.(name, told));
  });
}
