import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  NgZone,
  afterNextRender,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import {
  PhxChartComponent,
  PhxChartLegendComponent,
  phxChartColor,
  type PhxChartLegendItem,
  type PhxChartSeries,
} from '@globalart/phoenix-ui';
import {
  CHART_RANGES,
  isFractionLabel,
  RANGE_BUCKET_MS,
  MAX_PLOT_POINTS,
  alignLines,
  summaryOf,
  thinned,
  type ChartRange,
  type ChartReading,
  type LineSummary,
} from './chart';

const RANGE_PREFIX = 'keel.shell.home.range.';
const RANGE_LABEL_KEY = 'keel.shell.home.range_label';
const EMPTY_KEY = 'keel.shell.home.chart_empty';
const SUMMARY_KEY = 'keel.shell.home.chart_summary';
const LEGEND_KEY = 'keel.shell.home.chart_legend';
const PERCENT = 'percent';
const CHART_HEIGHT = 150;

export interface RangeChoice {
  range: ChartRange;
  label: string;
}

export interface SummaryLine {
  label: string;
  text: string;
}

@Component({
  selector: 'keel-home-chart',
  imports: [PhxChartComponent, PhxChartLegendComponent],
  template: `
    <div class="ranges" role="radiogroup" [attr.aria-label]="rangeLabel()">
      @for (choice of choices(); track choice.range) {
        <button
          type="button"
          role="radio"
          class="range"
          [class.range_on]="choice.range === range()"
          [attr.aria-checked]="choice.range === range()"
          [attr.tabindex]="choice.range === range() ? 0 : -1"
          [attr.data-range]="choice.range"
          (click)="pick(choice.range)"
          (keydown)="step($event, choice.range)"
        >
          {{ choice.label }}
        </button>
      }
    </div>
    <phx-chart
      class="plot"
      type="line"
      [series]="series()"
      [labels]="labels()"
      [height]="chartHeight"
      [area]="false"
      [smooth]="false"
      [legend]="false"
      [toggleable]="true"
      [valueFormat]="format()"
      [emptyText]="emptyText()"
      [label]="alternative()"
      [legendLabel]="legendLabel()"
      [locale]="locale()"
      [hidden]="hidden()"
    />
    @if (ends().length === 2) {
      <div class="ends" aria-hidden="true" data-chart-ends>
        <span>{{ ends()[0] }}</span>
        <span>{{ ends()[1] }}</span>
      </div>
    }
    <phx-chart-legend
      [items]="legendItems()"
      [hidden]="hidden()"
      toggleable
      [label]="legendLabel()"
      (toggle)="flip($event)"
    />
    <ul class="alternative" data-chart-summary>
      @for (line of summary(); track line.label) {
        <li>{{ line.text }}</li>
      }
    </ul>
  `,
  styles: `
    :host {
      display: block;
    }
    .ranges {
      display: flex;
      gap: 8px;
      margin-bottom: 8px;
    }
    .range {
      height: 30px;
      padding: 0 12px;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      cursor: pointer;
      background-color: var(--phx-tonal);
      border: 0;
      border-radius: 15px;
      outline: none;
    }
    @media (hover: hover) {
      .range:hover {
        background-color: var(--phx-tonal-hover, var(--phx-tonal));
      }
    }
    .range:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: 2px;
    }
    @media (hover: hover) {
      .range_on:hover {
        font-weight: 500;
        color: var(--phx-ink-inverse);
        background-color: var(--phx-accent);
      }
    }
    .range_on {
      font-weight: 500;
      color: var(--phx-ink-inverse);
      background-color: var(--phx-accent);
    }
    .plot {
      min-height: ${CHART_HEIGHT}px;
    }
    .plot {
      padding-inline-end: 4px;
    }
    .plot ::ng-deep .point {
      display: none;
    }
    .plot ::ng-deep text.axis[text-anchor='middle'] {
      display: none;
    }
    phx-chart-legend {
      display: block;
      margin-top: 8px;
    }
    @container phx-widget (min-width: 480px) {
      phx-chart-legend ::ng-deep .legend {
        display: flex;
        flex-wrap: wrap;
        gap: 8px 22px;
      }
    }
    .ends {
      display: flex;
      justify-content: space-between;
      padding: 0 4px 0 44px;
      font: var(--phx-text-12);
      color: var(--phx-ink-muted);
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
export class KeelHomeChartComponent {
  readonly chart = input.required<ChartReading>();
  readonly locale = input<string | undefined>(undefined);

  readonly rangeChange = output<ChartRange>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly zone = inject(NgZone);
  private readonly destroyRef = inject(DestroyRef);

  protected readonly chartHeight = CHART_HEIGHT;

  constructor() {
    afterNextRender(() => this.watchTicks());
  }
  protected readonly hidden = signal<string[]>([]);

  protected readonly range = computed(() => this.chart().range);
  protected readonly choices = computed<RangeChoice[]>(() =>
    CHART_RANGES.map((range) => ({ range, label: this.i18n.t(`${RANGE_PREFIX}${range}`) })),
  );
  protected readonly rangeLabel = computed(() => this.i18n.t(RANGE_LABEL_KEY));
  protected readonly emptyText = computed(() => this.i18n.t(EMPTY_KEY));
  protected readonly legendLabel = computed(() => this.i18n.t(LEGEND_KEY));

  private readonly full = computed(() =>
    alignLines(this.chart().lines, RANGE_BUCKET_MS[this.chart().range]),
  );
  private readonly aligned = computed(() => thinned(this.full(), MAX_PLOT_POINTS));
  private readonly percent = computed(() =>
    this.chart().lines.every((line) => line.unit === PERCENT),
  );

  protected readonly format = computed(() => {
    const percent = this.percent();
    const locale = this.locale();
    const number = new Intl.NumberFormat(locale, { maximumFractionDigits: 1 });
    return (value: number): string =>
      percent ? `${number.format(value)} %` : number.format(value);
  });

  protected readonly series = computed<PhxChartSeries[]>(() => {
    const { values } = this.aligned();
    return this.chart().lines.map((line, index) => ({
      key: line.key,
      label: this.i18n.t(line.label),
      values: values[index] ?? [],
    }));
  });

  protected readonly legendItems = computed<PhxChartLegendItem[]>(() =>
    this.chart().lines.map((line, index) => ({
      key: line.key,
      label: this.i18n.t(line.label),
      color: phxChartColor(index),
    })),
  );

  protected readonly labels = computed(() =>
    this.aligned().times.map((time) => this.dates.format(new Date(time))),
  );
  protected readonly ends = computed<string[]>(() => {
    const labels = this.labels();
    const first = labels[0];
    const last = labels[labels.length - 1];
    return first === undefined || last === undefined ? [] : [first, last];
  });

  protected readonly summary = computed<SummaryLine[]>(() => {
    const { values } = this.full();
    const format = this.format();
    return this.chart().lines.flatMap((line, index): SummaryLine[] => {
      const label = this.i18n.t(line.label);
      const summary: LineSummary | null = summaryOf(label, values[index] ?? []);
      return summary === null
        ? []
        : [
            {
              label,
              text: this.i18n.t(SUMMARY_KEY, {
                label,
                last: format(summary.last),
                min: format(summary.min),
                max: format(summary.max),
              }),
            },
          ];
    });
  });

  protected readonly alternative = computed(() =>
    this.summary()
      .map((line) => line.text)
      .join('. '),
  );

  protected flip(key: string): void {
    this.hidden.update((hidden) =>
      hidden.includes(key) ? hidden.filter((item) => item !== key) : [...hidden, key],
    );
  }

  private watchTicks(): void {
    const element = this.host.nativeElement;
    const sweep = (): void => {
      for (const label of element.querySelectorAll<SVGTextElement>(
        "text.axis[text-anchor='end']",
      )) {
        label.style.display = isFractionLabel(label.textContent ?? '') ? 'none' : '';
      }
    };
    this.zone.runOutsideAngular(() => {
      const observer = new MutationObserver(sweep);
      observer.observe(element, { childList: true, subtree: true, characterData: true });
      this.destroyRef.onDestroy(() => observer.disconnect());
      sweep();
    });
  }

  protected pick(range: ChartRange): void {
    if (range !== this.range()) {
      this.rangeChange.emit(range);
    }
  }

  protected step(event: KeyboardEvent, current: ChartRange): void {
    const shift = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1;
    if (!['ArrowRight', 'ArrowDown', 'ArrowLeft', 'ArrowUp'].includes(event.key)) {
      return;
    }
    event.preventDefault();
    const at = CHART_RANGES.indexOf(current);
    const next = CHART_RANGES[(at + shift + CHART_RANGES.length) % CHART_RANGES.length];
    if (next !== undefined) {
      this.pick(next);
      const group = (event.currentTarget as HTMLElement).parentElement;
      queueMicrotask(() => group?.querySelector<HTMLElement>(`[data-range="${next}"]`)?.focus());
    }
  }
}
