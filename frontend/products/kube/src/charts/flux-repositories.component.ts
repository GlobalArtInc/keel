import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  output,
  signal,
  type OnInit,
} from '@angular/core';
import { KeelClient, KeelDates, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { describeError } from '@globalart/keel/renderer';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import { ask, callErrorOf } from '../cluster-connect/connect';
import { OVERVIEW_KEYS } from '../shared/overview';
import {
  CHART_FLUX,
  REPOSITORY_KEYS,
  type FluxRepositories,
  type FluxRepository,
} from './repository';

let fluxTables = 0;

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
            @for (item of items(); track placeOf(item)) {
              <tr [attr.data-flux]="placeOf(item)">
                <td>{{ item.name }}</td>
                <td [attr.data-label]="t(keys.namespace)">{{ item.namespace }}</td>
                <td [attr.data-label]="t(keys.address)">{{ item.url }}</td>
                <td class="number">
                  @if (item.added) {
                    <span class="added">{{ t(keys.added) }}</span>
                  }
                  @if (item.kind === 'oci') {
                    <button
                      phxButton
                      type="button"
                      class="take"
                      [attr.aria-label]="t(keys.addChart) + ': ' + placeOf(item)"
                      (click)="picked.emit(item)"
                    >
                      {{ t(keys.addChart) }}
                    </button>
                  } @else if (!item.added) {
                    <button
                      phxButton
                      type="button"
                      class="take"
                      [attr.aria-label]="t(keys.addToKeel) + ': ' + placeOf(item)"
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
        @if (cut(); as cut) {
          <p class="none cut">{{ cut }}</p>
        }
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
    .cut {
      margin: 12px 0 0;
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
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartFluxComponent implements OnInit {
  readonly cluster = input.required<string>();

  readonly picked = output<FluxRepository>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  private readonly answer = signal<FluxRepositories | null>(null);

  protected readonly keys = REPOSITORY_KEYS;
  protected readonly headingId = `keel-kube-chart-flux-${++fluxTables}`;
  protected readonly failure = signal<CallError | null>(null);
  protected readonly refusal = computed(() => {
    const refusal = this.answer()?.refusal ?? null;
    return refusal?.reason === 'absent' ? null : refusal;
  });
  protected readonly items = computed(() => this.answer()?.items ?? []);
  protected readonly heading = computed(() =>
    this.i18n.t(REPOSITORY_KEYS.flux, { cluster: this.answer()?.cluster.name ?? '' }),
  );
  protected readonly cut = computed(() => {
    const answer = this.answer();
    if (answer === null || (!answer.more && answer.items.length === answer.total)) {
      return null;
    }
    const numbers = new Intl.NumberFormat(this.dates.locale());
    return this.i18n.t(OVERVIEW_KEYS.shown, {
      shown: numbers.format(answer.items.length),
      total: `${numbers.format(answer.total)}${answer.more ? '+' : ''}`,
    });
  });

  ngOnInit(): void {
    ask<FluxRepositories>(this.client, CHART_FLUX, { cluster: this.cluster() }).then(
      (answer) => this.answer.set(answer),
      (error: unknown) => this.failure.set(callErrorOf(error)),
    );
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected placeOf(source: FluxRepository): string {
    return `${source.object} ${source.namespace}/${source.name}`;
  }
}
