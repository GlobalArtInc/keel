import { Injectable, computed, signal, type Signal } from '@angular/core';

interface ReportedPanel {
  open: Signal<boolean>;
  raised: Signal<boolean>;
}

@Injectable({ providedIn: 'root' })
export class KeelAsideCover {
  private readonly panels = signal<readonly ReportedPanel[]>([]);

  readonly covered = computed(() => this.panels().some((panel) => panel.open()));
  readonly raised = computed(() => this.panels().some((panel) => panel.raised()));

  report(open: Signal<boolean>, raised: Signal<boolean>): () => void {
    const reported: ReportedPanel = { open, raised };
    this.panels.update((panels) => [...panels, reported]);
    return () => this.panels.update((panels) => panels.filter((panel) => panel !== reported));
  }
}
