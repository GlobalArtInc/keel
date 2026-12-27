import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KubeObjectNameComponent } from '../shared/object-name.component';
import { moment } from '../shared/time';
import { FLUX_KEYS, entryId, placeOf, type FluxChange } from './flux';

@Component({
  selector: 'keel-kube-flux-latest',
  imports: [KubeObjectNameComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.object) }}</th>
          <th scope="col">{{ t(keys.revision) }}</th>
          <th scope="col">{{ t(keys.applied) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.id) {
          <tr data-latest>
            <td>
              <keel-kube-object-name
                [entry]="row.entry"
                [meta]="row.meta"
                [linked]="linked()"
                (opened)="opened.emit($event)"
              />
            </td>
            <td class="revision">{{ row.entry.revision }}</td>
            <td class="when" [attr.data-label]="t(keys.applied)">{{ row.applied }}</td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  styles: `
    .revision {
      font-family: var(--phx-font-mono);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeFluxLatestComponent {
  readonly rows = input.required<readonly FluxChange[]>();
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
      applied: moment(entry.appliedAt, this.dates),
    })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
