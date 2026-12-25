import type { Signal } from '@angular/core';
import type { Observable } from 'rxjs';

export type KeelDuplexState = 'connecting' | 'open' | 'waiting' | 'closed';

export interface KeelDuplex {
  input(bytes: Uint8Array): void;
  resize(cols: number, rows: number): void;
  readonly output: Observable<Uint8Array>;
  readonly state: Signal<KeelDuplexState>;
  close(): void;
  retry(): void;
}
