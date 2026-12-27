import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { describeError, RETRY_KEY } from '@globalart/keel/renderer';
import type { CallError } from '@globalart/keel/meta';
import {
  PhxButtonComponent,
  PhxChartComponent,
  PhxChartLegendComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  type PhxChartLegendItem,
  type PhxChartSeries,
} from '@globalart/phoenix-ui';
import { DATE, TIME } from '../shared/time';
import {
  KEYS,
  type ClusterLoad,
  type LoadLine,
  type LoadPeriod,
  type MetricsState,
  type Missing,
} from './cluster';
import { measured, percent } from './format';
import { KubeUnavailableComponent } from './unavailable.component';

const PERIODS: readonly LoadPeriod[] = ['hour', 'day', 'week', 'month'];
const COLORS: Readonly<Record<LoadLine, string>> = {
  cpu: 'var(--phx-success)',
  memory: 'var(--phx-accent)',
};

export interface PeriodChoice {
  period: LoadPeriod;
  label: string;
}

export interface LineSummary {
  line: LoadLine;
  text: string;
}

@Component({
  selector: 'keel-kube-load',
  imports: [
    KubeUnavailableComponent,
    PhxButtonComponent,
    PhxChartComponent,
    PhxChartLegendComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
  ],
  template: `
    @if (missing() === 'denied') {
      <keel-kube-unavailable why="denied" [access]="access()" (opened)="accessOpened.emit()" />
    } @else if (metrics() === 'absent') {
      <p class="absent">{{ t(keys.noMetrics) }}</p>
    } @else {
      <div class="periods" role="group" [attr.aria-label]="t(keys.period)">
        @for (choice of choices(); track choice.period) {
          <button
            [phxButton]="choice.period === period() ? 'primary' : 'default'"
            type="button"
            rounded
            [attr.data-period]="choice.period"
            [attr.aria-pressed]="choice.period === period()"
            (click)="pick(choice.period)"
          >
            {{ choice.label }}
          </button>
        }
      </div>
      @if (missing(); as why) {
        <keel-kube-unavailable [why]="why" />
      }
      @if (load()) {
        @if (failure()) {
          <keel-kube-unavailable why="unread" />
        }
        @if (series().length && times().length) {
          <phx-chart
            class="plot"
            [class.single]="times().length === 1"
            type="line"
            [series]="series()"
            [labels]="labels()"
            [height]="150"
            [area]="false"
            [smooth]="false"
            [legend]="false"
            [valueFormat]="format"
            [label]="alternative()"
            [locale]="locale()"
          />
          <div class="ends" aria-hidden="true">
            <span>{{ labels()[0] }}</span>
            <span>{{ labels()[labels().length - 1] }}</span>
          </div>
          <phx-chart-legend [items]="legend()" [toggleable]="false" [label]="t(keys.legend)" />
          @if (since(); as text) {
            <p class="since">{{ text }}</p>
          }
          @if (gaps()) {
            <p class="gaps">{{ t(keys.gaps) }}</p>
          }
          <ul class="alternative">
            @for (line of summary(); track line.line) {
              <li>{{ line.text }}</li>
            }
          </ul>
        } @else {
          <p class="empty">{{ t(keys.noLoad) }}</p>
        }
      } @else {
        @if (failure(); as error) {
          <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="retried.emit()" />
        } @else {
          <div class="loading"><phx-loader [size]="24" /></div>
        }
      }
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      align-self: stretch;
      gap: 12px;
      min-width: 0;
      font: var(--phx-text-14);
    }
    .periods {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    p {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .plot ::ng-deep .point {
      display: none;
    }
    .plot.single ::ng-deep .point {
      display: inline;
    }
    .plot ::ng-deep text.axis[text-anchor='middle'] {
      display: none;
    }
    .ends {
      display: flex;
      justify-content: space-between;
      margin-top: -12px;
      padding: 0 12px 0 44px;
      font: var(--phx-text-12);
      color: var(--phx-ink-muted);
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .alternative {
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
      border: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeLoadComponent {
  readonly period = input.required<LoadPeriod>();
  readonly load = input.required<ClusterLoad | null>();
  readonly failure = input.required<CallError | null>();
  readonly metrics = input.required<MetricsState>();
  readonly missing = input.required<Missing | null>();
  readonly access = input(false);

  readonly picked = output<LoadPeriod>();
  readonly retried = output<void>();
  readonly accessOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly locale = computed(() => this.dates.locale());
  protected readonly format = (value: number): string => percent(value / 100);

  private readonly data = computed(() => measured(this.load()?.points ?? []));
  protected readonly times = computed(() => this.data().times);
  protected readonly gaps = computed(() => this.data().gaps);
  protected readonly since = computed(() => {
    const from = this.data().since;
    return from === null
      ? null
      : this.i18n.t(KEYS.readingsSince, { from: this.dates.format(from, { ...DATE, ...TIME }) });
  });
  protected readonly choices = computed<PeriodChoice[]>(() =>
    PERIODS.map((period) => ({ period, label: this.i18n.t(KEYS[period]) })),
  );
  protected readonly labels = computed(() =>
    this.times().map((time) => this.dates.format(time, { ...DATE, ...TIME })),
  );
  protected readonly series = computed<PhxChartSeries[]>(() =>
    this.data().series.map(({ line, values }) => ({
      key: line,
      label: this.i18n.t(KEYS[line]),
      color: COLORS[line],
      values,
    })),
  );
  protected readonly legend = computed<PhxChartLegendItem[]>(() =>
    this.data().series.map(({ line, values }) => ({
      key: line,
      label: this.i18n.t(KEYS.now, {
        name: this.i18n.t(KEYS[line]),
        value: this.format(values[values.length - 1] ?? 0),
      }),
      color: COLORS[line],
    })),
  );
  protected readonly summary = computed<LineSummary[]>(() =>
    this.data().series.flatMap(({ line, values }) =>
      values.length === 0
        ? []
        : [
            {
              line,
              text: this.i18n.t(KEYS.summary, {
                name: this.i18n.t(KEYS[line]),
                value: this.format(values[values.length - 1] ?? 0),
                min: this.format(Math.min(...values)),
                max: this.format(Math.max(...values)),
              }),
            },
          ],
    ),
  );
  protected readonly alternative = computed(() =>
    this.summary()
      .map((line) => line.text)
      .join('. '),
  );

  protected pick(period: LoadPeriod): void {
    if (period !== this.period()) {
      this.picked.emit(period);
    }
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
