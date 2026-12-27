import type { Signal } from '@angular/core';
import type { ScreenTarget } from '../navigation';

export interface KeelAsideRows {
  beside(row: string, step: 1 | -1): Promise<string | null>;
  has(row: string, step: 1 | -1): boolean;
  target(row: string): ScreenTarget | null;
  focus(row: string): void;
}

export abstract class KeelAside {
  abstract readonly row: Signal<string | null>;
  abstract open(row: string, target: ScreenTarget, label?: string): Promise<boolean>;
  abstract attach(rows: KeelAsideRows): () => void;
  widen?(): void;
  about?(name: string, kind: string): void;
}
