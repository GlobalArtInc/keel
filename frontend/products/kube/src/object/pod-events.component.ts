import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import type { Missing } from '../cluster/cluster';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { KEYS } from '../workload/workload';
import { eventRows } from './format';
import { OBJECT_KEYS, type ObjectEvent } from './object';

const SHOWN = 4;

@Component({
  selector: 'keel-kube-pod-events',
  imports: [KubeUnavailableComponent],
  template: `
    @if (missing(); as why) {
      <keel-kube-unavailable [why]="why" />
    }
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t('kube.event.column.status') }}</th>
            <th scope="col">{{ t(keys.what) }}</th>
            <th scope="col" class="number">{{ t('kube.event.column.lastAt') }}</th>
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track $index) {
            <tr>
              <td>
                <span class="state" [attr.data-tone]="row.tone">{{ row.type }}</span>
              </td>
              <td>{{ row.what }}</td>
              <td class="number">{{ row.when }}</td>
            </tr>
          }
        </tbody>
      </table>
      @if (events().length > shown) {
        <button type="button" class="link all-events" (click)="allOpened.emit()">
          {{ t(objectKeys.allEvents, { count: events().length }) }}
        </button>
      }
    } @else {
      @if (!missing()) {
        <p class="none">{{ t(keys.noEvents) }}</p>
      }
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    .all-events {
      display: block;
      margin: 8px 0 0 auto;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePodEventsComponent {
  readonly events = input.required<readonly ObjectEvent[]>();
  readonly missing = input.required<Missing | null>();

  readonly allOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly objectKeys = OBJECT_KEYS;
  protected readonly shown = SHOWN;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly rows = computed(() => {
    const latest = this.events().slice(0, SHOWN);
    const told = eventRows({ events: latest }, this.dates, this.translate);
    return latest.map(({ type }, index) => ({
      ...told[index],
      type: this.i18n.t(`kube.event.status.${type.toLowerCase()}`),
      tone: type === 'Warning' ? 'warning' : null,
    }));
  });

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
