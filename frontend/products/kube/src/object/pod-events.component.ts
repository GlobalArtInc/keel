import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import type { Missing } from '../cluster/cluster';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { injectAside } from '../shared/aside';
import { KEYS } from '../workload/workload';
import { eventRows } from './format';
import { OBJECT_KEYS, type ObjectEvent } from './object';

export const EVENTS_SHOWN = 4;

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
      @if (!beside && total() > shown) {
        <button
          type="button"
          class="link all-events"
          [attr.aria-label]="t(objectKeys.allEventsLabel, { count: total() })"
          (click)="allOpened.emit()"
        >
          {{ t(objectKeys.allEvents, { count: total() }) }}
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
  readonly total = input.required<number>();

  readonly allOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly objectKeys = OBJECT_KEYS;
  protected readonly shown = EVENTS_SHOWN;
  protected readonly beside = injectAside() !== null;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly rows = computed(() =>
    eventRows({ events: this.events().slice(0, EVENTS_SHOWN) }, this.dates, this.translate),
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
