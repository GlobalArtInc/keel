import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxIconComponent } from '@globalart/phoenix-ui';
import { KubeEventTableComponent, eventKind } from '../shared/event-table.component';
import { eventText, moment } from './format';
import { KEYS, type EventView } from './workload';

const SHOWN = 4;

@Component({
  selector: 'keel-kube-events',
  imports: [KubeEventTableComponent, PhxIconComponent],
  template: `
    @if (rows().length) {
      <keel-kube-event-table [rows]="rows()" />
      @if (!all() && events().length > shown) {
        <p>
          <button type="button" class="link more" (click)="all.set(true)">
            {{ t(keys.openEvents) }}
          </button>
        </p>
      }
    } @else {
      <p class="none">
        <phx-icon name="circle-check" color="success" [size]="16" />
        <span>{{ t(keys.noEvents) }}</span>
      </p>
    }
  `,
  styles: `
    p {
      margin: 0;
    }
    .none {
      display: flex;
      gap: 8px;
      align-items: center;
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeEventsComponent {
  readonly events = input.required<readonly EventView[]>();
  readonly workload = input.required<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly keys = KEYS;
  protected readonly shown = SHOWN;
  protected readonly all = signal(false);

  protected readonly rows = computed(() => {
    const events = this.all() ? this.events() : this.events().slice(0, SHOWN);
    return events.map((event) => ({
      ...eventKind(event.warning, this.translate),
      when: event.lastAt === null ? '' : moment(event.lastAt, this.dates),
      what: eventText(event, this.workload(), this.translate),
    }));
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
