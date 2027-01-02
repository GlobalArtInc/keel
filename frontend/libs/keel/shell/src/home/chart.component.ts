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
import { PhxSwitcherComponent, type PhxSwitcherOption } from '@globalart/phoenix-ui';
import {
  PhxChartComponent,
  PhxChartLegendComponent,
  phxChartColor,
  type PhxChartLegendItem,
  type PhxChartSeries,
} from '@globalart/phoenix-ui/chart';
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

@Component({
  selector: 'keel-home-chart',
  imports: [PhxChartComponent, PhxChartLegendComponent, PhxSwitcherComponent],
  template: `
    <phx-switcher
      appearance="pills"
      [options]="choices()"
      [value]="range()"
      [label]="rangeLabel()"
      (change)="pick($event)"
    />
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
      [points]="false"
      axisLabels="ends"
      [summary]="summary()"
      [valueFormat]="format()"
      [emptyText]="emptyText()"
      [legendLabel]="legendLabel()"
      [locale]="locale()"
      [hidden]="hidden()"
    />
    <phx-chart-legend
      [items]="legendItems()"
      [hidden]="hidden()"
      toggleable
      inline
      [label]="legendLabel()"
      (toggle)="flip($event)"
    />
  `,
  styles: `
    :host {
      display: block;
    }
    phx-switcher {
      margin-bottom: 8px;
    }
    .plot {
      min-height: ${CHART_HEIGHT}px;
    }
    phx-chart-legend {
      display: block;
      margin-top: 8px;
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
  protected readonly choices = computed<PhxSwitcherOption<ChartRange>[]>(() =>
    CHART_RANGES.map((range) => ({ value: range, label: this.i18n.t(`${RANGE_PREFIX}${range}`) })),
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
  protected readonly summary = computed<string[]>(() => {
    const { values } = this.full();
    const format = this.format();
    return this.chart().lines.flatMap((line, index): string[] => {
      const label = this.i18n.t(line.label);
      const summary: LineSummary | null = summaryOf(label, values[index] ?? []);
      return summary === null
        ? []
        : [
            this.i18n.t(SUMMARY_KEY, {
              label,
              last: format(summary.last),
              min: format(summary.min),
              max: format(summary.max),
            }),
          ];
    });
  });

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
    this.rangeChange.emit(range);
  }
}
