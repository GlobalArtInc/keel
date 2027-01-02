import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  afterRenderEffect,
  booleanAttribute,
  computed,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import {
  PhxButtonComponent,
  type PhxRowAction,
  type PhxStatusValue,
  PhxAgeComponent,
} from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import { NO_STATUS } from '../columns';
import { dateFormatter, numberFormatter } from '../intl';
import { KeelMethodIconComponent } from '../icon/method-icon.component';
import { restOf, stagesOf, type CompactColumn, type CompactStage } from './compact';
import { CELL_ICON_GAP, CELL_ICON_SIZE, isBlankCell } from './dressed';
import { ageFormatOf, dateOf, relativeClock } from './relative';
import { tagTextOf } from './tag';

export interface CompactAct {
  action: PhxRowAction<Row>;
  row: Row;
}

@Component({
  selector: 'keel-compact-table',
  imports: [NgTemplateOutlet, PhxAgeComponent, PhxButtonComponent, KeelMethodIconComponent],
  template: `
    <div #wrap class="wrap">
      <table
        #table
        class="table"
        [class.table_clip]="clip()"
        [class.table_stack]="stacked()"
        [attr.aria-label]="label()"
      >
        <thead>
          <tr>
            @for (column of shown(); track column.key) {
              <th
                scope="col"
                [class.rest]="column.key === rest()"
                [class.end]="column.kind === 'number'"
                [attr.data-column]="column.key"
              >
                <span [class.sr]="wordless(column, $index)">{{ column.label }}</span>
              </th>
            }
            @if (action(); as single) {
              <th scope="col" class="action">
                <span class="sr">{{ single.label }}</span>
              </th>
            }
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row[rowKey()]) {
            <tr
              [class.clickable]="clickable()"
              [attr.tabindex]="clickable() ? 0 : null"
              (click)="rowClick.emit(row)"
              (keydown.enter)="onEnter($event, row)"
            >
              @for (column of shown(); track column.key) {
                <td
                  [class.rest]="column.key === rest()"
                  [class.end]="column.kind === 'number'"
                  [attr.data-column]="column.key"
                >
                  @switch (column.kind) {
                    @case ('status') {
                      @let status = statusOf(column, row);
                      @let dot = wordless(column, $index);
                      @if (status.status === none) {
                        <span class="blank">—</span>
                      } @else {
                        <span [class.status]="!dot">
                          <span
                            class="mark"
                            [attr.role]="dot ? 'img' : null"
                            [attr.data-status]="status.status"
                            [attr.aria-label]="dot ? status.label : null"
                            [attr.title]="dot ? status.label : null"
                          ></span>
                          @if (!dot) {
                            <span class="text">{{ status.label }}</span>
                          }
                        </span>
                      }
                    }
                    @case ('tag') {
                      @if (tagText(column, row) === '' && !column.empty) {
                        <span class="blank">—</span>
                      }
                      <ng-container
                        *ngTemplateOutlet="pill; context: { column: column, row: row }"
                      />
                    }
                    @default {
                      @if (column.icon?.(row); as kind) {
                        <span class="iconed">
                          <keel-method-icon [kind]="kind" [size]="iconSize" />
                          <ng-container
                            *ngTemplateOutlet="plain; context: { column: column, row: row }"
                          />
                        </span>
                      } @else {
                        <ng-container
                          *ngTemplateOutlet="plain; context: { column: column, row: row }"
                        />
                      }
                    }
                  }
                  @for (tag of column.tags; track tag.key) {
                    <ng-container *ngTemplateOutlet="pill; context: { column: tag, row: row }" />
                  }
                </td>
              }
              @if (action(); as single) {
                <td class="action">
                  @if (!(single.hidden?.(row) ?? false)) {
                    <button
                      phxButton
                      type="button"
                      class="button"
                      [attr.data-action]="single.id"
                      (click)="press($event, single, row)"
                    >
                      {{ single.label }}
                    </button>
                  }
                </td>
              }
            </tr>
          }
        </tbody>
      </table>
    </div>
    <ng-template #plain let-column="column" let-row="row">
      @if (column.empty && blank(column, row)) {
        <span class="text empty">{{ column.empty }}</span>
      } @else if (column.kind === 'relative' && momentOf(column, row) !== null) {
        <phx-age
          class="text"
          [value]="momentOf(column, row)"
          [format]="ageFormatOf(column.locale)"
          [fullFormat]="column.full"
          [locale]="column.locale"
        />
      } @else {
        @let text = textOf(column, row);
        @if (text === '' && column.kind !== 'icon' && untagged(column, row)) {
          <span class="blank">—</span>
        } @else {
          <span class="text" [attr.title]="titleOf(column, row)">{{ text }}</span>
        }
      }
    </ng-template>
    <ng-template #pill let-column="column" let-row="row">
      @if (tagText(column, row); as text) {
        @let hue = slotOf()(column.key, column.read(row));
        <span
          class="tag"
          [attr.data-column]="column.key"
          [attr.data-hue]="hue"
          [style.color]="'var(--keel-tag-' + hue + '-fg)'"
          [style.background-color]="'var(--keel-tag-' + hue + '-bg)'"
          [attr.title]="text"
          >{{ text }}</span
        >
      } @else if (column.empty) {
        <span class="empty aside" [attr.data-column]="column.key">{{ column.empty }}</span>
      }
    </ng-template>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .wrap {
      overflow: hidden;
    }
    .table {
      min-width: 100%;
      width: max-content;
      border-collapse: collapse;
    }
    .table_clip {
      width: 100%;
    }
    th,
    td {
      height: 36px;
      padding: 0 8px;
      font: var(--phx-text-14);
      text-align: start;
      white-space: nowrap;
    }
    tr > :first-child {
      padding-inline-start: 0;
    }
    tr > :last-child {
      padding-inline-end: 0;
    }
    th {
      height: 32px;
      font: var(--phx-text-13);
      color: var(--phx-ink-muted);
    }
    thead tr {
      border-bottom: 1px solid var(--phx-line);
    }
    tbody tr + tr {
      border-top: 1px solid var(--phx-line);
    }
    .end {
      text-align: end;
    }
    .rest {
      width: 100%;
    }
    .table_clip .rest {
      max-width: 0;
    }
    .table_clip .text {
      display: block;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .iconed {
      display: inline-flex;
      gap: ${CELL_ICON_GAP}px;
      align-items: center;
      max-width: 100%;
      min-width: 0;
    }
    .empty {
      color: var(--phx-ink-muted);
    }
    .aside {
      margin-inline-start: 8px;
    }
    .table_stack .aside {
      display: block;
      margin: 2px 0 4px;
    }
    .clickable {
      cursor: pointer;
    }
    .action {
      width: 1px;
      text-align: end;
    }
    .button {
      height: 28px;
      padding-block: 0;
    }
    .blank {
      color: var(--phx-ink-muted);
    }
    .status {
      display: inline-flex;
      gap: 8px;
      align-items: center;
    }
    .mark {
      display: inline-block;
      width: 8px;
      height: 8px;
      background: var(--phx-ink-faint);
      border-radius: 50%;
    }
    .mark[data-status='success'] {
      background: var(--phx-success);
    }
    .mark[data-status='warning'] {
      background: var(--phx-warning);
    }
    .mark[data-status='danger'] {
      background: var(--phx-danger);
    }
    .mark[data-status='info'] {
      background: var(--phx-info);
    }
    .tag {
      display: inline-block;
      padding: 0 10px;
      margin-inline-start: 8px;
      font: var(--phx-heading-14);
      line-height: 22px;
      border-radius: var(--phx-radius-compact);
    }
    .table_stack .tag {
      display: block;
      width: min-content;
      margin: 2px 0 4px;
      line-height: 18px;
      text-align: center;
      white-space: normal;
    }
    .sr {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelCompactTableComponent {
  readonly columns = input.required<readonly CompactColumn[]>();
  readonly rows = input.required<readonly Row[]>();
  readonly rowKey = input.required<string>();
  readonly dotFirst = input(false, { transform: booleanAttribute });
  readonly action = input<PhxRowAction<Row> | null>(null);
  readonly clickable = input(false, { transform: booleanAttribute });
  readonly label = input<string | null>(null);
  readonly slotOf = input<(key: string, value: unknown) => number>(() => 10);

  readonly rowClick = output<Row>();
  readonly act = output<CompactAct>();

  private readonly wrap = viewChild.required<ElementRef<HTMLElement>>('wrap');
  private readonly table = viewChild.required<ElementRef<HTMLTableElement>>('table');
  private readonly injector = inject(Injector);
  private readonly destroyRef = inject(DestroyRef);
  private readonly width = signal(0);
  private readonly epoch = signal(0);

  protected readonly none = NO_STATUS;
  protected readonly iconSize = CELL_ICON_SIZE;
  protected readonly rest = computed(() => restOf(this.columns()));
  protected readonly stages = computed<CompactStage[]>(() =>
    stagesOf(this.columns(), this.dotFirst()),
  );
  protected readonly stage = linkedSignal<unknown, number>({
    source: () => [this.columns(), this.rows(), this.width(), this.epoch(), this.dotFirst()],
    computation: () => 0,
  });
  private readonly current = computed(() => this.stages()[this.stage()] ?? this.stages()[0]);
  protected readonly clip = computed(() => this.stage() >= this.stages().length - 1);
  protected readonly shown = computed<CompactColumn[]>(() => {
    const dropped = new Set(this.current()?.dropped);
    return this.columns().filter((column) => !dropped.has(column.key));
  });
  private readonly dotted = computed(() => this.current()?.dots ?? false);
  protected readonly stacked = computed(() => this.current()?.stack ?? false);
  private readonly short = computed(() => this.current()?.short ?? false);
  private readonly hasMoments = computed(() =>
    this.columns().some((column) => column.kind === 'relative'),
  );
  private readonly now = relativeClock(this.hasMoments);
  protected readonly ageFormatOf = ageFormatOf;

  constructor() {
    afterNextRender(() => {
      if (typeof ResizeObserver !== 'undefined') {
        const observer = new ResizeObserver((entries) => {
          const last = entries.at(-1);
          if (last !== undefined) {
            this.width.set(Math.floor(last.contentRect.width));
          }
        });
        observer.observe(this.wrap().nativeElement);
        this.destroyRef.onDestroy(() => observer.disconnect());
      }
      if (typeof document !== 'undefined' && document.fonts !== undefined) {
        void document.fonts.ready.then(() => this.epoch.update((value) => value + 1));
      }
    });
    afterRenderEffect(() => {
      this.columns();
      this.rows();
      this.width();
      this.epoch();
      this.dotFirst();
      untracked(() => this.measure());
    });
  }

  private measure(): void {
    const stage = this.stage();
    if (stage >= this.stages().length - 1) {
      return;
    }
    const wrap = this.wrap().nativeElement;
    const table = this.table().nativeElement;
    if (table.offsetWidth > wrap.clientWidth) {
      this.stage.set(stage + 1);
      afterNextRender(() => this.measure(), { injector: this.injector });
    }
  }

  protected wordless(column: CompactColumn, index: number): boolean {
    return column.kind === 'status' && (this.dotted() || (this.dotFirst() && index === 0));
  }

  protected blank(column: CompactColumn, row: Row): boolean {
    return isBlankCell(column.read(row));
  }

  protected statusOf(column: CompactColumn, row: Row): PhxStatusValue {
    const value = column.read(row);
    if (value !== null && typeof value === 'object' && 'status' in value) {
      return value as PhxStatusValue;
    }
    if (value === null || value === undefined) {
      return { status: NO_STATUS, label: '' };
    }
    return { status: 'default', label: String(value) };
  }

  protected momentOf(column: CompactColumn, row: Row): number | null {
    return dateOf(column.read(row))?.getTime() ?? null;
  }

  protected textOf(column: CompactColumn, row: Row): string {
    const value = column.read(row);
    if (value === null || value === undefined) {
      return '';
    }
    const date = column.kind === 'moment' || column.kind === 'relative' ? dateOf(value) : null;
    if (date !== null) {
      return this.short()
        ? shortOf(column, date, this.now())
        : formatOf(column, column.format, date);
    }
    if (column.kind === 'number' && typeof value === 'number') {
      return numberOf(value, column.locale);
    }
    if (column.kind === 'icon' && typeof value === 'object' && 'label' in value) {
      return String(value.label ?? '');
    }
    return String(value);
  }

  protected titleOf(column: CompactColumn, row: Row): string {
    if (column.title !== undefined) {
      return column.title(row);
    }
    const date =
      column.kind === 'moment' || column.kind === 'relative' ? dateOf(column.read(row)) : null;
    return date === null ? this.textOf(column, row) : formatOf(column, column.full, date);
  }

  protected untagged(column: CompactColumn, row: Row): boolean {
    return column.tags.every((tag) => this.tagText(tag, row) === '' && !tag.empty);
  }

  protected tagText(column: CompactColumn, row: Row): string {
    return tagTextOf(column.read(row));
  }

  protected onEnter(event: Event, row: Row): void {
    if (event.target === event.currentTarget) {
      this.rowClick.emit(row);
    }
  }

  protected press(event: Event, action: PhxRowAction<Row>, row: Row): void {
    event.stopPropagation();
    this.act.emit({ action, row });
  }
}

function shortOf(column: CompactColumn, date: Date, now: number): string {
  const zone = column.full.timeZone;
  const day = (value: Date | number): string =>
    formatOf(column, { dateStyle: 'short', timeZone: zone }, new Date(value));
  const options: Intl.DateTimeFormatOptions =
    day(date) === day(now)
      ? { hour: 'numeric', minute: '2-digit', timeZone: zone }
      : { month: 'short', day: 'numeric', timeZone: zone };
  return formatOf(column, options, date);
}

function formatOf(column: CompactColumn, options: Intl.DateTimeFormatOptions, date: Date): string {
  try {
    return dateFormatter(column.locale, options).format(date);
  } catch {
    return date.toISOString();
  }
}

function numberOf(value: number, locale: string): string {
  try {
    return numberFormatter(locale).format(value);
  } catch {
    return String(value);
  }
}
