import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KEYS, type Translate } from '../workload/workload';

export interface EventKind {
  type: string;
  tone: 'warning' | null;
}

export interface EventRow extends Partial<EventKind> {
  when: string;
  what: string;
}

export function eventKind(warning: boolean, t: Translate): EventKind {
  return {
    type: t(`kube.event.status.${warning ? 'warning' : 'normal'}`),
    tone: warning ? 'warning' : null,
  };
}

@Component({
  selector: 'keel-kube-event-table',
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.when) }}</th>
          @if (typed()) {
            <th scope="col">{{ t('kube.event.column.status') }}</th>
          }
          <th scope="col">{{ t(keys.what) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of rows(); track $index) {
          <tr>
            <td class="when">{{ row.when }}</td>
            @if (typed()) {
              <td class="when">
                <span class="state" [attr.data-tone]="row.tone">{{ row.type }}</span>
              </td>
            }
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
  protected readonly typed = computed(() => this.rows().some((row) => row.type !== undefined));

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
