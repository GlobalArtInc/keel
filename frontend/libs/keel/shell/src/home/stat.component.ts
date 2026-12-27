import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { PhxButtonComponent, PhxSkeletonComponent } from '@globalart/phoenix-ui';
import type { StatReading } from './dashboard';
import { KeelSparklineComponent } from './sparkline.component';

@Component({
  selector: 'keel-home-stat',
  imports: [KeelSparklineComponent, PhxSkeletonComponent, PhxButtonComponent],
  template: `
    @let reading = stat();
    @if (error() !== null) {
      <div class="text failed">
        <span class="label" role="alert">{{ title() }}: {{ error() }}</span>
        <button phxButton type="button" data-action="retry" (click)="retry.emit()">
          {{ retryLabel() }}
        </button>
      </div>
    } @else if (reading !== null) {
      <div class="text">
        <span class="value" data-stat-value
          >{{ number() }}
          @if (unit() !== '') {
            <span class="unit">{{ unit() }}</span>
          }
        </span>
        <span class="label">{{ title() }}</span>
        @if (reading.note !== null) {
          <span class="note" data-stat-note>{{ reading.note }}</span>
        }
      </div>
      @if (reading.points.length > 1) {
        <keel-sparkline class="spark" [points]="reading.points" [label]="sparklineLabel()" />
      }
    } @else {
      <phx-skeleton class="skeleton" [height]="52" />
    }
  `,
  styles: `
    :host {
      display: grid;
      grid-template-columns: minmax(min-content, 1fr) minmax(0, 120px);
      gap: 12px;
      align-items: end;
      min-height: 76px;
      padding: 12px 16px;
      background-color: var(--phx-surface);
      border-radius: 12px;
    }
    .text {
      display: flex;
      flex-direction: column;
      min-width: 0;
    }
    .value {
      font: 600 26px/32px var(--phx-font-sans);
      font-variant-numeric: tabular-nums;
      color: var(--phx-ink);
    }
    .unit {
      margin-left: 4px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .label {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: break-word;
    }
    .note {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: break-word;
    }
    .failed {
      grid-column: 1 / -1;
    }
    .failed .label {
      overflow-wrap: anywhere;
    }
    .spark {
      height: 34px;
    }
    .skeleton {
      grid-column: 1 / -1;
    }
    @media (max-width: 959px) {
      :host {
        grid-template-columns: minmax(0, 1fr);
      }
      .spark {
        display: none;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeStatComponent {
  readonly title = input.required<string>();
  readonly stat = input<StatReading | null>(null);
  readonly error = input<string | null>(null);
  readonly unit = input('');
  readonly locale = input<string | undefined>(undefined);
  readonly sparklineLabel = input('');
  readonly retryLabel = input('');

  readonly retry = output<void>();

  protected readonly number = computed(() => {
    const stat = this.stat();
    return stat === null ? '' : new Intl.NumberFormat(this.locale()).format(stat.value);
  });
}
