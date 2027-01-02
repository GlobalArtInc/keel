import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import type { Missing } from '../cluster/cluster';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { OBJECT_KEYS } from '../object/object';
import { KEYS } from '../workload/workload';
import { injectAside } from './aside';
import { KubeEventTableComponent, type EventRow } from './event-table.component';

@Component({
  selector: 'keel-kube-events-panel',
  imports: [KubeEventTableComponent, KubeUnavailableComponent, PhxPanelComponent],
  template: `
    <phx-panel [plain]="beside">
      @if (leftOut(); as text) {
        <p class="closed left-out">{{ text }}</p>
        @if (editable()) {
          <button type="button" class="link edit-cluster" (click)="edited.emit()">
            {{ t(editLabel) }}
          </button>
        }
      } @else {
        @if (missing(); as why) {
          <keel-kube-unavailable [why]="why" />
        }
        @if (rows().length) {
          <keel-kube-event-table [rows]="rows()" />
          @if (shown(); as text) {
            <p class="closed shown">{{ text }}</p>
          }
        } @else {
          @if (!missing()) {
            <p class="closed">{{ t(keys.noEvents) }}</p>
          }
        }
      }
    </phx-panel>
  `,
  styleUrl: './table.css',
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
    .shown {
      margin-top: 8px;
    }
    .link {
      margin-top: 8px;
      font: var(--phx-text-14);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeEventsPanelComponent {
  readonly rows = input.required<readonly EventRow[]>();
  readonly missing = input.required<Missing | null>();
  readonly leftOut = input<string | null>(null);
  readonly shown = input<string | null>(null);
  readonly editable = input(false);

  readonly edited = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly beside = injectAside() !== null;
  protected readonly keys = KEYS;
  protected readonly editLabel = OBJECT_KEYS.editCluster;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
