import { inject } from '@angular/core';
import { KeelAside } from '@globalart/keel/renderer';

export interface Widening {
  widen?(): void;
}

export type Aside = KeelAside & Widening;

export function injectAside(): Aside | null {
  return inject(KeelAside, { optional: true });
}
