import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KEYS, type ClusterPage } from './cluster';
import { factRows } from './format';

@Component({
  selector: 'keel-kube-facts',
  template: `
    <dl class="facts">
      @for (row of rows(); track row.id) {
        <div>
          <dt>{{ row.label }}</dt>
          <dd [attr.data-row]="row.id">
            @for (line of row.lines; track $index) {
              <span [class.state]="$first && row.tone" [attr.data-tone]="$first ? row.tone : null">
                {{ line }}
              </span>
            }
            @if (row.denied && access()) {
              <button type="button" class="link change-access" (click)="accessOpened.emit()">
                {{ changeLabel() }}
              </button>
            }
          </dd>
        </div>
      }
    </dl>
  `,
  styleUrls: ['../shared/table.css', '../shared/facts.css'],
  styles: `
    .facts {
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    dd .link {
      align-self: flex-start;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeFactsComponent {
  readonly page = input.required<ClusterPage>();
  readonly access = input(false);

  readonly accessOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly rows = computed(() =>
    factRows(this.page(), this.dates, (key, params) => this.i18n.t(key, params)),
  );
  protected readonly changeLabel = computed(() => this.i18n.t(KEYS.changeAccess));
}
