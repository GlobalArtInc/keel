import { Injectable, signal } from '@angular/core';
import type { PhxTableDensity } from '@globalart/phoenix-ui';

export const DENSITY_STORAGE_KEY = 'keel.density.v1';

export function parseDensity(text: string | null): PhxTableDensity {
  return text === 'compact' ? 'compact' : 'default';
}

function readDensity(): PhxTableDensity {
  try {
    return parseDensity(localStorage.getItem(DENSITY_STORAGE_KEY));
  } catch {
    return 'default';
  }
}

function writeDensity(density: PhxTableDensity): void {
  try {
    localStorage.setItem(DENSITY_STORAGE_KEY, density);
  } catch {
    return;
  }
}

@Injectable({ providedIn: 'root' })
export class KeelTableDensity {
  private readonly density = signal(readDensity());

  readonly value = this.density.asReadonly();

  set(density: PhxTableDensity): void {
    this.density.set(density);
    writeDensity(density);
  }
}
