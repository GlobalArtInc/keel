import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import type { Choice } from '@globalart/keel/meta';
import {
  PHX_LABELS,
  PhxCheckboxComponent,
  PhxFieldErrorComponent,
  PhxFieldHintComponent,
  PhxSearchbarComponent,
  PhxTooltipDirective,
} from '@globalart/phoenix-ui';
import { MATRIX_FILTER_ROWS, rowsOf, type MatrixRow, type MatrixShape } from './matrix';
import { boxesOf, setBox } from './matrix-edit';

export interface MatrixColumnLabel {
  name: string;
  short: string;
  full: string;
}

export interface MatrixRowError {
  message: string;
  columns: string[];
}

interface MatrixLine {
  key: string;
  label: string;
  hint: string | null;
  locked: ReadonlySet<string>;
  boxes: Record<string, boolean>;
}

@Component({
  selector: 'keel-matrix',
  imports: [
    PhxCheckboxComponent,
    PhxFieldErrorComponent,
    PhxFieldHintComponent,
    PhxSearchbarComponent,
    PhxTooltipDirective,
  ],
  template: `
    <div class="box">
      @if (filterable()) {
        <phx-searchbar
          block
          [collapsible]="false"
          [hideOnBlur]="false"
          [debounce]="0"
          [label]="labels.filter"
          [placeholder]="labels.filter"
          [value]="query()"
          (valueChange)="query.set($event)"
        />
      }
      <div class="table" role="table" [attr.aria-label]="title()">
        <div class="head" role="row">
          <span class="head__title" role="columnheader">{{ title() }}</span>
          @for (column of columns(); track column.name) {
            <span
              class="head__column"
              role="columnheader"
              [attr.aria-label]="column.full"
              [phxTooltip]="column.full"
              >{{ column.short }}</span
            >
          }
        </div>
        @for (line of shown(); track line.key) {
          <div class="row" role="row" [class.row_invalid]="errors()[line.key] !== undefined">
            <div class="row__name" role="rowheader">
              <span class="row__label">{{ line.label }}</span>
              @if (line.hint; as hint) {
                <span class="row__hint">{{ hint }}</span>
              }
            </div>
            @for (column of columns(); track column.name) {
              <div class="cell" role="cell">
                <phx-checkbox
                  [checked]="line.boxes[column.name]"
                  [disabled]="disabled() || line.locked.has(column.name)"
                  [invalid]="invalidBox(line.key, column.name)"
                  [ariaLabel]="line.label + ', ' + column.full"
                  (change)="toggle(line, column.name, $event)"
                />
                <span class="cell__label" aria-hidden="true" (click)="flip(line, column.name)">{{
                  column.short
                }}</span>
              </div>
            }
            @if (errors()[line.key]; as failure) {
              <phx-field-error class="row__error" [text]="failure.message" />
            }
          </div>
        } @empty {
          <p class="empty" role="status">{{ loading() ? labels.loading : emptyText() }}</p>
        }
      </div>
      @if (error(); as error) {
        <phx-field-error [text]="error" />
      }
    </div>
    @if (hint(); as hint) {
      <phx-field-hint class="hint" [text]="hint" />
    }
  `,
  styles: `
    :host {
      display: flex;
      align-items: flex-start;
      width: 100%;
      max-width: 100%;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    .box {
      display: flex;
      flex: 1 1 auto;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
      max-width: var(--keel-matrix-max-width, 760px);
    }
    .table {
      min-width: 0;
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-large);
      overflow: hidden;
    }
    .head,
    .row {
      display: grid;
      grid-template-columns: minmax(0, 1fr) repeat(var(--keel-matrix-columns), 56px);
      align-items: center;
      column-gap: 4px;
      padding: 0 12px;
    }
    .head {
      min-height: 40px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .head__column {
      text-align: center;
    }
    .row {
      min-height: 46px;
      border-top: 1px solid var(--phx-line);
    }
    .row:hover {
      background-color: var(--phx-surface);
    }
    .row__name {
      min-width: 0;
      padding: 8px 0;
      overflow-wrap: anywhere;
    }
    .row__label {
      font: var(--phx-heading-14);
    }
    .row__hint {
      margin-left: 4px;
      color: var(--phx-ink-muted);
    }
    .cell {
      display: flex;
      align-items: center;
      justify-content: center;
    }
    .cell__label {
      display: none;
    }
    .row__error {
      grid-column: 1 / -1;
      padding-bottom: 8px;
    }
    .empty {
      margin: 0;
      padding: 16px 12px;
      color: var(--phx-ink-muted);
      text-align: center;
    }
    .hint {
      flex-shrink: 0;
      margin: 2px 0 0 8px;
    }
    @media (max-width: 640px) {
      :host {
        flex-direction: column;
        gap: 8px;
      }
      .box {
        align-self: stretch;
      }
      .hint {
        margin: 0;
      }
      .head,
      .row {
        grid-template-columns: repeat(var(--keel-matrix-columns), auto) minmax(0, 1fr);
        justify-content: start;
        column-gap: 16px;
      }
      .head__column {
        display: none;
      }
      .head__title {
        grid-column: 1 / -1;
      }
      .row__name {
        grid-column: 1 / -1;
        padding: 8px 0 4px;
      }
      .cell {
        justify-content: flex-start;
        gap: 6px;
        padding-bottom: 8px;
      }
      .cell__label {
        display: inline;
        color: var(--phx-ink-muted);
        cursor: pointer;
      }
    }
  `,
  host: {
    '[style.--keel-matrix-columns]': 'columns().length',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelMatrixComponent {
  readonly shape = input.required<MatrixShape>();
  readonly columns = input.required<readonly MatrixColumnLabel[]>();
  readonly choices = input<readonly Choice[]>([]);
  readonly value = input<unknown>([]);
  readonly title = input('');
  readonly errors = input<Record<string, MatrixRowError>>({});
  readonly disabled = input(false);
  readonly loading = input(false);
  readonly hint = input<string | null>(null);
  readonly error = input<string | null>(null);
  readonly valueChange = output<MatrixRow[]>();

  protected readonly labels = inject(PHX_LABELS);
  protected readonly query = signal('');

  private readonly lines = computed<MatrixLine[]>(() => {
    const shape = this.shape();
    const held = new Map(rowsOf(this.value(), shape).map((row) => [row[shape.key] as string, row]));
    const lines = this.choices().map((choice) => ({
      key: choice.value,
      label: choice.label,
      hint: choice.hint ?? null,
      locked: new Set(choice.locked ?? []),
      boxes: boxesOf(held.get(choice.value), shape),
    }));
    const listed = new Set(lines.map((line) => line.key));
    for (const [key, row] of held) {
      if (!listed.has(key)) {
        lines.push({ key, label: key, hint: null, locked: new Set(), boxes: boxesOf(row, shape) });
      }
    }
    return lines;
  });
  protected readonly filterable = computed(() => this.lines().length > MATRIX_FILTER_ROWS);
  protected readonly shown = computed(() => {
    const query = this.query().trim().toLowerCase();
    if (!this.filterable() || query === '') {
      return this.lines();
    }
    return this.lines().filter((line) =>
      [line.label, line.hint ?? '', line.key].some((text) => text.toLowerCase().includes(query)),
    );
  });
  protected readonly emptyText = computed(() =>
    this.filterable() ? this.labels.nothingMatches : this.labels.nothingFound,
  );

  protected invalidBox(row: string, column: string): boolean {
    return this.errors()[row]?.columns.includes(column) ?? false;
  }

  protected toggle(line: MatrixLine, column: string, checked: boolean): void {
    this.valueChange.emit(
      setBox(this.value(), this.shape(), line.key, column, checked, [...line.locked]),
    );
  }

  protected flip(line: MatrixLine, column: string): void {
    if (!this.disabled() && !line.locked.has(column)) {
      this.toggle(line, column, !line.boxes[column]);
    }
  }
}
