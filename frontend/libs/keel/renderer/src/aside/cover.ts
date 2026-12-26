import { Injectable, computed, signal, type Signal } from '@angular/core';

@Injectable({ providedIn: 'root' })
export class KeelAsideCover {
  private readonly panels = signal<readonly Signal<boolean>[]>([]);

  readonly covered = computed(() => this.panels().some((open) => open()));

  report(open: Signal<boolean>): () => void {
    this.panels.update((panels) => [...panels, open]);
    return () => this.panels.update((panels) => panels.filter((panel) => panel !== open));
  }
}
