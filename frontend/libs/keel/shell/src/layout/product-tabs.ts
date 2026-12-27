import { Injectable, effect, inject, linkedSignal, untracked } from '@angular/core';
import { KeelBoot } from '@globalart/keel/client';
import { PhxTabsService } from '@globalart/phoenix-ui';

export interface TabNarrow {
  section: string;
  chosen: string;
  value: string;
}

@Injectable({ providedIn: 'root' })
export class KeelProductTabs {
  private readonly boot = inject(KeelBoot);
  private readonly tabs = inject(PhxTabsService);
  private readonly narrows = linkedSignal<string | null, ReadonlyMap<string, TabNarrow>>({
    source: () => this.boot.principal()?.id ?? null,
    computation: () => new Map(),
  });

  constructor() {
    effect(() => {
      const open = new Set(this.tabs.tabs().map((tab) => tab.id));
      untracked(() => this.retain(open));
    });
  }

  narrowOf(tab: string): TabNarrow | null {
    return this.narrows().get(tab) ?? null;
  }

  keepNarrow(tab: string, narrow: TabNarrow): void {
    const held = this.narrows().get(tab);
    if (
      held?.section === narrow.section &&
      held.chosen === narrow.chosen &&
      held.value === narrow.value
    ) {
      return;
    }
    this.narrows.set(new Map(this.narrows()).set(tab, narrow));
  }

  private retain(open: ReadonlySet<string>): void {
    const held = [...this.narrows()];
    const kept = held.filter(([tab]) => open.has(tab));
    if (kept.length !== held.length) {
      this.narrows.set(new Map(kept));
    }
  }
}
