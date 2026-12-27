import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KeelNavigation, RETRY_KEY } from '@globalart/keel/renderer';
import { PhxButtonComponent, PhxEmptyComponent } from '@globalart/phoenix-ui';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { OBJECT_KEYS, type Refusal } from '../object/object';
import { CLUSTER_RIGHTS, RIGHTS_KEYS } from '../rights/rights';

const SETTLED_BY_CLUSTER: ReadonlySet<Refusal['reason']> = new Set([
  'secrets_off',
  'outside',
  'left_out',
  'nothing_read',
  'create_view_only',
  'create_full',
]);

@Component({
  selector: 'keel-kube-refusal',
  imports: [PhxButtonComponent, PhxEmptyComponent],
  template: `
    <phx-empty
      class="refusal"
      [attr.data-reason]="refusal().reason"
      [title]="refusal().title"
      [text]="refusal().text"
      [headingLevel]="2"
    >
      @if (refusal().reason === 'outdated' && screens().has(rightsScreen)) {
        <button phxButton="primary" type="button" class="update-rights" (click)="rights()">
          {{ t(keys.updateRights) }}
        </button>
      }
      @if (refusal().reason === 'foreign' && screens().has(rightsScreen)) {
        <button phxButton="primary" type="button" class="open-rights" (click)="rights()">
          {{ t(rightsKeys.title) }}
        </button>
      }
      @if (settled.has(refusal().reason) && screens().has(editScreen)) {
        <button phxButton="primary" type="button" class="edit-cluster" (click)="edit()">
          {{ t(keys.editCluster) }}
        </button>
      }
      @if (refusal().reason === 'silent') {
        <button phxButton="primary" type="button" class="retry" (click)="retried.emit()">
          {{ t(retry) }}
        </button>
      }
    </phx-empty>
  `,
  styles: `
    :host {
      display: contents;
    }
    phx-empty {
      overflow-wrap: anywhere;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeRefusalComponent {
  readonly refusal = input.required<Refusal>();
  readonly cluster = input.required<string>();
  readonly screens = input.required<ReadonlySet<string>>();

  readonly retried = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);

  protected readonly keys = OBJECT_KEYS;
  protected readonly rightsKeys = RIGHTS_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly rightsScreen = CLUSTER_RIGHTS;
  protected readonly editScreen = CLUSTER_EDIT;
  protected readonly settled = SETTLED_BY_CLUSTER;

  protected rights(): void {
    void this.navigation.screen({ screen: CLUSTER_RIGHTS, params: { cluster: this.cluster() } });
  }

  protected edit(): void {
    void this.navigation.screen({ screen: CLUSTER_EDIT, params: { id: this.cluster() } });
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
