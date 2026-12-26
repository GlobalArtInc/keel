import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KEYS } from '../workload/workload';

export interface EventRow {
  when: string;
  what: string;
}

@Component({
  selector: 'keel-kube-event-table',
  template: `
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
  `,
  styleUrl: './table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeEventTableComponent {
  readonly rows = input.required<readonly EventRow[]>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = KEYS;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
