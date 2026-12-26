import { effect, inject, untracked } from '@angular/core';
import { Router } from '@angular/router';
import { KEEL_WORKSPACE } from '@globalart/keel/renderer';

export interface TabSubject {
  id: string;
  cluster: string;
  name: string;
  kind: string;
}

export function injectTabName(func: string, read: () => TabSubject | null): void {
  const workspace = inject(KEEL_WORKSPACE, { optional: true });
  const router = inject(Router);
  effect(() => {
    const subject = read();
    if (subject === null) {
      return;
    }
    untracked(() => {
      const { id, cluster = subject.cluster } = router.parseUrl(router.url).queryParams;
      if (id === subject.id && cluster === subject.cluster) {
        workspace?.retitle(func, `${subject.name} · ${subject.kind}`, false, true);
      }
    });
  });
}
