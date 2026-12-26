import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KubeObjectNameComponent } from '../shared/object-name.component';
import { bytes } from '../workload/format';
import { AUTOSCALING_KEYS, type PendingPod } from './autoscaling';

const MINUTE_MS = 60_000;
const HOUR_MINUTES = 60;
const DAY_MINUTES = 1440;

@Component({
  selector: 'keel-kube-pending-pods',
  imports: [KubeObjectNameComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.pod) }}</th>
          <th scope="col">{{ t(keys.reason) }}</th>
          <th scope="col">{{ t(keys.cpu) }}</th>
          <th scope="col">{{ t(keys.memory) }}</th>
          <th scope="col">{{ t(keys.waiting) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.id) {
          <tr data-pending>
            <td>
              <keel-kube-object-name
                [entry]="row.pod"
                [meta]="row.pod.namespace"
                [linked]="linked()"
                (opened)="opened.emit($event)"
              />
            </td>
            <td>
              {{ row.pod.reason }}
              @if (row.pod.message) {
                <div class="detail">{{ row.pod.message }}</div>
              }
            </td>
            <td class="amount" [attr.data-label]="t(keys.cpu)">{{ row.cpu }}</td>
            <td class="amount" [attr.data-label]="t(keys.memory)">{{ row.memory }}</td>
            <td class="amount" [attr.data-label]="t(keys.waiting)">{{ row.waited }}</td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  styles: `
    .amount {
      white-space: nowrap;
    }
    .detail {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePendingPodsComponent {
  readonly pods = input.required<readonly PendingPod[]>();
  readonly linked = input(false);

  readonly opened = output<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = AUTOSCALING_KEYS;

  protected readonly shown = computed(() => {
    const now = Date.now();
    return this.pods().map((pod) => ({
      pod,
      id: `${pod.namespace}/${pod.name}`,
      cpu: this.cpu(pod.cpu),
      memory: pod.memory === null ? '—' : bytes(pod.memory, this.dates.locale()),
      waited: this.waited(pod.since, now),
    }));
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private cpu(cores: number | null): string {
    if (cores === null) {
      return '—';
    }
    const value = new Intl.NumberFormat(this.dates.locale(), { maximumFractionDigits: 3 }).format(
      cores,
    );
    return this.i18n.t(cores === 1 ? AUTOSCALING_KEYS.core : AUTOSCALING_KEYS.cores, { value });
  }

  private waited(since: string, now: number): string {
    const minutes = Math.max(0, Math.floor((now - Date.parse(since)) / MINUTE_MS));
    if (minutes < HOUR_MINUTES) {
      return this.i18n.t(AUTOSCALING_KEYS.minutes, { count: minutes });
    }
    return minutes < DAY_MINUTES
      ? this.i18n.t(AUTOSCALING_KEYS.hours, { count: Math.floor(minutes / HOUR_MINUTES) })
      : this.i18n.t(AUTOSCALING_KEYS.days, { count: Math.floor(minutes / DAY_MINUTES) });
  }
}
