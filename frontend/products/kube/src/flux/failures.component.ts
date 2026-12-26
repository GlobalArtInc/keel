import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KubeObjectNameComponent } from '../shared/object-name.component';
import { moment } from '../shared/time';
import { FLUX_KEYS, entryId, placeOf, type FluxFailure } from './flux';

@Component({
  selector: 'keel-kube-flux-failures',
  imports: [KubeObjectNameComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.object) }}</th>
          <th scope="col">{{ t(keys.reason) }}</th>
          <th scope="col">{{ t(keys.since) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.id) {
          <tr data-failure>
            <td>
              <keel-kube-object-name
                [entry]="row.entry"
                [meta]="row.meta"
                [linked]="linked()"
                (opened)="opened.emit($event)"
              />
            </td>
            <td>
              <span class="state" data-tone="danger">{{ row.entry.reason ?? '—' }}</span>
              @if (row.entry.message) {
                <div class="message">{{ row.entry.message }}</div>
              }
            </td>
            <td class="when" [attr.data-label]="t(keys.since)">{{ row.since }}</td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  styles: `
    .message {
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeFluxFailuresComponent {
  readonly rows = input.required<readonly FluxFailure[]>();
  readonly linked = input(false);

  readonly opened = output<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = FLUX_KEYS;

  protected readonly shown = computed(() =>
    this.rows().map((entry) => ({
      entry,
      id: entryId(entry),
      meta: placeOf(entry),
      since: entry.since ? moment(entry.since, this.dates) : '—',
    })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
