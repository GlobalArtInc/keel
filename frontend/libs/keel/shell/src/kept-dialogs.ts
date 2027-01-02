import { Injectable } from '@angular/core';
import type { PhxModalRef } from '@globalart/phoenix-ui';

@Injectable({ providedIn: 'root' })
export class KeelKeptDialogs {
  private readonly refs = new WeakSet<PhxModalRef>();

  keep(ref: PhxModalRef): void {
    this.refs.add(ref);
  }

  keeps(ref: PhxModalRef): boolean {
    return this.refs.has(ref);
  }
}
