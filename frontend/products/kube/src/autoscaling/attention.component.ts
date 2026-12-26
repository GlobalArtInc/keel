import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KubeObjectNameComponent } from '../shared/object-name.component';
import { AUTOSCALING_KEYS, KIND_NAMES, type Autoscaler, type AutoscalerState } from './autoscaling';

const TONES: Readonly<Record<AutoscalerState, string>> = {
  broken: 'danger',
  limited: 'warning',
  paused: 'muted',
};

@Component({
  selector: 'keel-kube-attention',
  imports: [KubeObjectNameComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.object) }}</th>
          <th scope="col">{{ t(keys.target) }}</th>
          <th scope="col">{{ t(keys.stateColumn) }}</th>
          <th scope="col">{{ t(keys.replicas) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.id) {
          <tr data-attention>
            <td>
              <keel-kube-object-name
                [entry]="row.entry"
                [meta]="row.meta"
                [linked]="linked()"
                (opened)="opened.emit($event)"
              />
            </td>
            <td [attr.data-label]="t(keys.target)">{{ row.entry.target }}</td>
            <td>
              <span class="state" [attr.data-tone]="row.tone">{{ row.state }}</span>
              @if (row.entry.text) {
                <div class="detail">{{ row.entry.text }}</div>
              }
            </td>
            <td [attr.data-label]="t(keys.replicas)">{{ row.replicas }}</td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  styles: `
    .detail {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAttentionComponent {
  readonly rows = input.required<readonly Autoscaler[]>();
  readonly linked = input(false);

  readonly opened = output<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = AUTOSCALING_KEYS;

  protected readonly shown = computed(() =>
    this.rows().map((entry) => ({
      entry,
      id: [entry.kind, entry.namespace, entry.name].join('/'),
      meta: [KIND_NAMES[entry.kind] ?? entry.kind, entry.namespace].filter(Boolean).join(' · '),
      tone: TONES[entry.state],
      state: this.i18n.t(`${AUTOSCALING_KEYS.state}.${entry.state}`),
      replicas: this.replicas(entry),
    })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private replicas({ current, max }: Autoscaler): string {
    if (current === null) {
      return '—';
    }
    return max === null
      ? String(current)
      : this.i18n.t(AUTOSCALING_KEYS.replicasOf, { current, max });
  }
}
