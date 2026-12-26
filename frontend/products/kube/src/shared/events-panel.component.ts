import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import type { Missing } from '../cluster/cluster';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { KEYS } from '../workload/workload';
import { KubeEventTableComponent, type EventRow } from './event-table.component';

@Component({
  selector: 'keel-kube-events-panel',
  imports: [KubeEventTableComponent, KubeUnavailableComponent, PhxPanelComponent],
  template: `
    <phx-panel>
      @if (missing(); as why) {
        <keel-kube-unavailable [why]="why" />
      }
      @if (rows().length) {
        <keel-kube-event-table [rows]="rows()" />
      } @else {
        @if (!missing()) {
          <p class="closed">{{ t(keys.noEvents) }}</p>
        }
      }
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .closed {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeEventsPanelComponent {
  readonly rows = input.required<readonly EventRow[]>();
  readonly missing = input.required<Missing | null>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = KEYS;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
