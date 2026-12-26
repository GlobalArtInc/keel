import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  input,
  output,
  signal,
  type OnInit,
} from '@angular/core';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { describeError } from '@globalart/keel/renderer';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import { ask, callErrorOf } from '../cluster-connect/connect';
import { CLUSTER_GET } from '../cluster-edit/edit';
import {
  CHART_FLUX,
  REPOSITORY_KEYS,
  type FluxRepositories,
  type FluxRepository,
} from './repository';

interface NamedCluster {
  name: string;
}

@Component({
  selector: 'keel-kube-chart-flux',
  imports: [PhxButtonComponent],
  template: `
    @if (failure(); as error) {
      <p class="none refused">{{ t(keys.fluxFailed, { reason: describe(error) }) }}</p>
    }
    @if (refusal(); as refusal) {
      <p class="none refused" [attr.data-reason]="refusal.reason">
        <strong>{{ refusal.title }}</strong> {{ refusal.text }}
      </p>
    } @else if (items().length) {
      <section>
        <h2 [id]="headingId">{{ heading() }}</h2>
        <table [attr.aria-labelledby]="headingId">
          <thead>
            <tr>
              <th scope="col">{{ t(keys.name) }}</th>
              <th scope="col">{{ t(keys.namespace) }}</th>
              <th scope="col">{{ t(keys.address) }}</th>
              <th scope="col" class="number">
                <span class="hidden">{{ t(keys.actions) }}</span>
              </th>
            </tr>
          </thead>
          <tbody>
            @for (item of items(); track item.namespace + '/' + item.name) {
              <tr [attr.data-flux]="item.name">
                <td>{{ item.name }}</td>
                <td>{{ item.namespace }}</td>
                <td>{{ item.url }}</td>
                <td class="number">
                  @if (item.added) {
                    <span class="added">{{ t(keys.added) }}</span>
                  }
                  @if (item.kind === 'oci') {
                    <button
                      phxButton
                      type="button"
                      class="take"
                      [attr.aria-label]="t(keys.addChart) + ': ' + item.name"
                      (click)="picked.emit(item)"
                    >
                      {{ t(keys.addChart) }}
                    </button>
                  } @else if (!item.added) {
                    <button
                      phxButton
                      type="button"
                      class="take"
                      [attr.aria-label]="t(keys.addToKeel) + ': ' + item.name"
                      (click)="picked.emit(item)"
                    >
                      {{ t(keys.addToKeel) }}
                    </button>
                  }
                </td>
              </tr>
            }
          </tbody>
        </table>
      </section>
    }
  `,
  styles: `
    section {
      padding-top: 16px;
      border-top: 1px solid var(--phx-line);
    }
    h2 {
      margin: 0 0 8px;
      font: var(--phx-heading-18);
    }
    td {
      vertical-align: middle;
    }
    .added {
      margin-right: 8px;
      color: var(--phx-ink-muted);
    }
    .hidden {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartFluxComponent implements OnInit {
  readonly cluster = input.required<string>();

  readonly picked = output<FluxRepository>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);

  private readonly answer = signal<FluxRepositories | null>(null);
  private readonly clusterName = signal<string | null>(null);
  private gone = false;

  protected readonly keys = REPOSITORY_KEYS;
  protected readonly headingId = 'keel-kube-chart-flux-heading';
  protected readonly failure = signal<CallError | null>(null);
  protected readonly refusal = computed(() => {
    const refusal = this.answer()?.refusal ?? null;
    return refusal?.reason === 'absent' ? null : refusal;
  });
  protected readonly items = computed(() => this.answer()?.items ?? []);
  protected readonly heading = computed(() => {
    const cluster = this.clusterName();
    return cluster === null
      ? this.i18n.t(REPOSITORY_KEYS.fluxHere)
      : this.i18n.t(REPOSITORY_KEYS.flux, { cluster });
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  ngOnInit(): void {
    ask<FluxRepositories>(this.client, CHART_FLUX, { cluster: this.cluster() }).then(
      (answer) => {
        if (this.gone) {
          return;
        }
        this.answer.set(answer);
        if (answer.items.length > 0) {
          this.readClusterName();
        }
      },
      (error: unknown) => this.failure.set(callErrorOf(error)),
    );
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private readClusterName(): void {
    ask<NamedCluster>(this.client, CLUSTER_GET, { id: this.cluster() }).then(
      (cluster) => this.clusterName.set(cluster.name),
      () => this.clusterName.set(null),
    );
  }
}
