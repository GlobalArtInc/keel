import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { eventText, moment } from './format';
import { KEYS, type EventView } from './workload';

const SHOWN = 4;

@Component({
  selector: 'keel-kube-events',
  template: `
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.when) }}</th>
            <th scope="col">{{ t(keys.what) }}</th>
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track $index) {
            <tr>
              <td class="when">{{ row.when }}</td>
              <td>{{ row.what }}</td>
            </tr>
          }
        </tbody>
      </table>
      @if (!all() && events().length > shown) {
        <p>
          <button type="button" class="link more" (click)="all.set(true)">
            {{ t(keys.openEvents) }}
          </button>
        </p>
      }
    } @else {
      <p class="none">{{ t(keys.noEvents) }}</p>
    }
  `,
  styleUrl: './table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeEventsComponent {
  readonly events = input.required<readonly EventView[]>();
  readonly workload = input.required<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly shown = SHOWN;
  protected readonly all = signal(false);

  protected readonly rows = computed(() => {
    const events = this.all() ? this.events() : this.events().slice(0, SHOWN);
    return events.map((event) => ({
      when: event.lastAt === null ? '' : moment(event.lastAt, this.dates),
      what: eventText(event, this.workload(), (key, params) => this.i18n.t(key, params)),
    }));
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
