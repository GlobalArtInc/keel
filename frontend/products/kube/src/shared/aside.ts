import { inject } from '@angular/core';
import { KeelAside } from '@globalart/keel/renderer';

export function injectAside(): KeelAside | null {
  return inject(KeelAside, { optional: true });
}
