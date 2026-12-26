import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KubeObjectNameComponent } from '../shared/object-name.component';
import type { OverviewEntry } from '../shared/overview';
import { FLUX_KEYS, entryId, placeOf } from './flux';

@Component({
  selector: 'keel-kube-flux-suspended',
  imports: [KubeObjectNameComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.object) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.id) {
          <tr data-suspended>
            <td>
              <keel-kube-object-name
                [entry]="row.entry"
                [meta]="row.meta"
                [linked]="linked()"
                (opened)="opened.emit($event)"
              />
            </td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeFluxSuspendedComponent {
  readonly rows = input.required<readonly OverviewEntry[]>();
  readonly linked = input(false);

  readonly opened = output<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = FLUX_KEYS;

  protected readonly shown = computed(() =>
    this.rows().map((entry) => ({ entry, id: entryId(entry), meta: placeOf(entry) })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
