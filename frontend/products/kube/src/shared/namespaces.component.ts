import {
  CdkFixedSizeVirtualScroll,
  CdkVirtualForOf,
  CdkVirtualScrollViewport,
} from '@angular/cdk/scrolling';
import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  booleanAttribute,
  computed,
  forwardRef,
  inject,
  input,
  output,
  signal,
  viewChild,
} from '@angular/core';
import { NG_VALUE_ACCESSOR, type ControlValueAccessor } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxFieldErrorComponent,
  PhxIconComponent,
  PhxLoaderComponent,
  PhxTagsFieldComponent,
  PhxVisualCheckboxComponent,
} from '@globalart/phoenix-ui';
import {
  PICKER_KEYS,
  READS_KEYS,
  isPastedList,
  joinedNames,
  pastedNames,
  pickerRows,
  type NamespaceChoice,
  type PickerRow,
} from './namespaces';

export type Picking = 'chosen' | 'left';

const ROW_HEIGHT = 32;
const SHOWN_ROWS = 9;
const VIRTUAL_FROM = 100;
const STEPS: Readonly<Record<string, number>> = {
  ArrowDown: 1,
  ArrowUp: -1,
  PageDown: SHOWN_ROWS,
  PageUp: -SHOWN_ROWS,
};

let lists = 0;

@Component({
  selector: 'keel-kube-namespaces',
  imports: [
    CdkFixedSizeVirtualScroll,
    CdkVirtualForOf,
    CdkVirtualScrollViewport,
    NgTemplateOutlet,
    PhxFieldErrorComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxTagsFieldComponent,
    PhxVisualCheckboxComponent,
  ],
  providers: [
    {
      provide: NG_VALUE_ACCESSOR,
      useExisting: forwardRef(() => KubeNamespacesComponent),
      multi: true,
    },
  ],
  template: `
    @if (reason(); as said) {
      <p class="reason">{{ said }}</p>
    }
    @if (choices() !== null) {
      <div class="box" [class.invalid]="error() !== null">
        <div class="search">
          <phx-icon name="search" [size]="16" color="muted" />
          <input
            type="text"
            class="find"
            role="combobox"
            aria-expanded="true"
            aria-autocomplete="list"
            autocomplete="off"
            spellcheck="false"
            [attr.aria-controls]="listId"
            [attr.aria-activedescendant]="activeId()"
            [attr.aria-label]="t(keys.find)"
            [placeholder]="t(keys.find)"
            [value]="query()"
            [disabled]="disabled()"
            (input)="typed($event)"
            (keydown)="searchKey($event)"
            (paste)="pasteFound($event)"
          />
        </div>
        @if (query() && matched().length) {
          <button type="button" class="select-all" [disabled]="disabled()" (click)="selectAll()">
            {{ t(keys.selectAll, { count: matched().length }) }}
          </button>
        }
        @if (virtual()) {
          <cdk-virtual-scroll-viewport
            #list
            class="list viewport"
            role="listbox"
            aria-multiselectable="true"
            tabindex="0"
            [itemSize]="rowHeight"
            [id]="listId"
            [attr.aria-label]="label()"
            [attr.aria-activedescendant]="activeId()"
            (click)="clicked($event)"
            (keydown)="listKey($event)"
          >
            <div
              *cdkVirtualFor="let row of rows(); let index = index; trackBy: trackRow"
              class="option"
              role="option"
              [id]="rowId(row)"
              [class.selected]="row.selected"
              [class.active]="index === active()"
              [attr.data-index]="index"
              [attr.data-name]="row.name"
              [attr.aria-selected]="row.selected"
              [attr.aria-posinset]="index + 1"
              [attr.aria-setsize]="rows().length"
            >
              <ng-container *ngTemplateOutlet="line; context: { $implicit: row }" />
            </div>
          </cdk-virtual-scroll-viewport>
        } @else {
          <div
            #list
            class="list"
            role="listbox"
            aria-multiselectable="true"
            tabindex="0"
            [id]="listId"
            [attr.aria-label]="label()"
            [attr.aria-activedescendant]="activeId()"
            (click)="clicked($event)"
            (keydown)="listKey($event)"
          >
            @for (row of rows(); track row.kind + row.name; let index = $index) {
              <div
                class="option"
                role="option"
                [id]="rowId(row)"
                [class.selected]="row.selected"
                [class.active]="index === active()"
                [attr.data-index]="index"
                [attr.data-name]="row.name"
                [attr.aria-selected]="row.selected"
              >
                <ng-container *ngTemplateOutlet="line; context: { $implicit: row }" />
              </div>
            }
          </div>
        }
        @if (!rows().length) {
          <p class="none">{{ t(keys.none) }}</p>
        }
        <div class="footer">
          <span class="count" aria-live="polite">{{ counted() }}</span>
          <button
            type="button"
            class="clear"
            [disabled]="disabled() || !held().length"
            (click)="clear()"
          >
            {{ t(keys.clear) }}
          </button>
        </div>
      </div>
      @if (error(); as text) {
        <phx-field-error [text]="text" />
      }
    } @else if (busy()) {
      <div class="loading"><phx-loader [size]="24" /></div>
    } @else {
      <phx-tags-field
        [value]="held()"
        [placeholder]="t(fieldName)"
        [disabled]="disabled()"
        [error]="error()"
        width="full"
        (valueChange)="commit($event)"
        (paste)="pasteTags($event)"
      />
    }

    <ng-template #line let-row>
      @if (row.kind === 'add') {
        <phx-icon name="plus" [size]="16" />
        <span class="name">{{ t(keys.add, { name: row.name }) }}</span>
      } @else {
        <phx-visual-checkbox [checked]="row.selected" [disabled]="disabled()" />
        <span class="name">{{ row.name }}</span>
        @if (row.absent) {
          <span class="mark">{{ t(absentKey()) }}</span>
        }
        @if (row.system) {
          <span class="tag">{{ t(keys.system) }}</span>
        }
        @if (row.note) {
          <span class="note">{{ row.note }}</span>
        }
      }
    </ng-template>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
      font: var(--phx-text-14);
    }
    .box {
      overflow: hidden;
      border: 1px solid var(--phx-line-strong);
      border-radius: var(--phx-radius-small);
    }
    .box.invalid {
      border-color: var(--phx-danger);
    }
    .search {
      display: flex;
      gap: 10px;
      align-items: center;
      padding: 0 12px;
      border-bottom: 1px solid var(--phx-line);
    }
    .search:focus-within {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .find {
      flex: 1;
      min-width: 0;
      height: var(--phx-control-height);
      padding: 0;
      font: inherit;
      color: var(--phx-ink);
      background: transparent;
      border: 0;
      outline: none;
    }
    .select-all,
    .clear {
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      background: transparent;
      border: 0;
      cursor: pointer;
    }
    .select-all {
      display: block;
      width: 100%;
      height: 32px;
      padding: 0 12px;
      text-align: left;
      border-bottom: 1px solid var(--phx-line);
    }
    .clear:disabled {
      color: var(--phx-ink-muted);
      cursor: default;
    }
    .list {
      max-height: 288px;
      overflow-y: auto;
      overscroll-behavior: contain;
    }
    .list:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .list.viewport {
      width: 100%;
      height: 288px;
    }
    .option {
      display: flex;
      gap: 10px;
      align-items: center;
      box-sizing: border-box;
      height: 32px;
      padding: 0 12px;
      border-bottom: 1px solid var(--phx-line);
      cursor: pointer;
    }
    .option.selected {
      background-color: var(--phx-accent-soft);
    }
    @media (hover: hover) {
      .option:hover {
        background-color: var(--phx-surface-hover);
      }
    }
    .box:focus-within .option.active {
      background-color: var(--phx-surface-hover);
    }
    .name {
      flex: 1;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .tag {
      padding: 0 8px;
      background-color: var(--phx-tonal);
      border-radius: var(--phx-radius-tiny);
    }
    .tag,
    .mark,
    .note {
      flex-shrink: 0;
      color: var(--phx-ink-muted);
    }
    .note {
      min-width: 64px;
      text-align: right;
    }
    .none,
    .reason {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .none {
      padding: 6px 12px;
    }
    .footer {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      justify-content: space-between;
      padding: 8px 12px;
      border-top: 1px solid var(--phx-line);
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 16px 0;
    }
  `,
  host: {
    '(focusout)': 'blurred($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeNamespacesComponent implements ControlValueAccessor {
  readonly choices = input.required<readonly NamespaceChoice[] | null>();
  readonly label = input.required<string>();
  readonly busy = input(false, { transform: booleanAttribute });
  readonly reason = input<string | null>(null);
  readonly error = input<string | null>(null);
  readonly addable = input(true, { transform: booleanAttribute });
  readonly partial = input(false, { transform: booleanAttribute });
  readonly total = input<number | null>(null);
  readonly picking = input<Picking>('chosen');
  readonly absentKey = input<string>(PICKER_KEYS.missing);

  readonly sought = output<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly list = viewChild<string, ElementRef<HTMLElement>>('list', {
    read: ElementRef,
  });

  private readonly heldValue = signal<string[]>([]);
  private readonly pinned = signal<string[]>([]);
  private readonly heldQuery = signal('');
  private readonly heldActive = signal(0);
  private readonly heldDisabled = signal(false);

  private onChange: (value: string[]) => void = () => undefined;
  private onTouched: () => void = () => undefined;

  protected readonly keys = PICKER_KEYS;
  protected readonly fieldName = READS_KEYS.namespaces;
  protected readonly rowHeight = ROW_HEIGHT;
  protected readonly listId = `kube-namespaces-${++lists}`;

  readonly held = this.heldValue.asReadonly();
  readonly query = this.heldQuery.asReadonly();
  readonly disabled = this.heldDisabled.asReadonly();

  readonly rows = computed(() =>
    pickerRows({
      choices: this.choices() ?? [],
      value: this.heldValue(),
      pinned: this.pinned(),
      query: this.heldQuery(),
      partial: this.partial(),
      addable: this.addable(),
    }),
  );
  readonly matched = computed(() => this.rows().filter((row) => row.kind === 'name'));
  readonly virtual = computed(() => this.rows().length > VIRTUAL_FROM);
  readonly active = computed(() => Math.min(this.heldActive(), this.rows().length - 1));
  readonly activeId = computed(() => {
    const row = this.rows()[this.active()];
    return row === undefined ? null : this.rowId(row);
  });
  readonly counted = computed(() => {
    const count = this.heldValue().length;
    const total = this.total() ?? (this.partial() ? null : (this.choices()?.length ?? null));
    const left = this.picking() === 'left';
    if (total === null) {
      return this.t(left ? PICKER_KEYS.left : PICKER_KEYS.chosen, { count });
    }
    return this.t(left ? PICKER_KEYS.leftOf : PICKER_KEYS.chosenOf, { count, total });
  });

  protected readonly trackRow = (_index: number, row: PickerRow): string => row.kind + row.name;

  writeValue(value: string[] | null): void {
    const names = value ?? [];
    this.heldValue.set(names);
    this.pinned.set(names);
  }

  registerOnChange(fn: (value: string[]) => void): void {
    this.onChange = fn;
  }

  registerOnTouched(fn: () => void): void {
    this.onTouched = fn;
  }

  setDisabledState(disabled: boolean): void {
    this.heldDisabled.set(disabled);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected rowId(row: PickerRow): string {
    return `${this.listId}-${row.kind}-${row.name}`;
  }

  protected commit(value: string[]): void {
    this.heldValue.set(value);
    this.onChange(value);
  }

  protected typed(event: Event): void {
    this.seek((event.target as HTMLInputElement).value);
  }

  protected selectAll(): void {
    this.commit(
      joinedNames(
        this.heldValue(),
        this.matched().map((row) => row.name),
      ),
    );
  }

  protected clear(): void {
    this.pinned.set([]);
    this.commit([]);
  }

  protected clicked(event: Event): void {
    const row = (event.target as HTMLElement).closest<HTMLElement>('[data-index]');
    if (row !== null) {
      const index = Number(row.dataset['index']);
      this.heldActive.set(index);
      this.toggle(index);
    }
  }

  protected searchKey(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      if (this.heldQuery() !== '') {
        event.preventDefault();
        event.stopPropagation();
        this.seek('');
      }
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      this.toggle(this.active());
      return;
    }
    this.step(event);
  }

  protected listKey(event: KeyboardEvent): void {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      this.toggle(this.active());
    } else if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      this.move(event.key === 'Home' ? 0 : this.rows().length - 1);
    } else {
      this.step(event);
    }
  }

  protected pasteFound(event: ClipboardEvent): void {
    const names = this.pasted(event);
    if (names !== null && this.addable()) {
      event.preventDefault();
      this.pinned.set(joinedNames(this.pinned(), names));
      this.commit(joinedNames(this.heldValue(), names));
    }
  }

  protected pasteTags(event: ClipboardEvent): void {
    const names = this.pasted(event);
    if (names !== null) {
      event.preventDefault();
      this.commit(joinedNames(this.heldValue(), names));
    }
  }

  protected blurred(event: FocusEvent): void {
    if (!this.element.nativeElement.contains(event.relatedTarget as Node | null)) {
      this.onTouched();
    }
  }

  private pasted(event: ClipboardEvent): string[] | null {
    const text = event.clipboardData?.getData('text/plain') ?? '';
    return this.disabled() || !isPastedList(text) ? null : pastedNames(text);
  }

  private seek(query: string): void {
    this.heldQuery.set(query);
    this.pinned.set(this.heldValue());
    this.heldActive.set(0);
    this.sought.emit(query);
  }

  private toggle(index: number): void {
    const row = this.rows()[index];
    if (row === undefined || this.disabled()) {
      return;
    }
    if (row.kind === 'add') {
      this.commit(joinedNames(this.heldValue(), [row.name]));
      this.seek('');
      return;
    }
    const value = this.heldValue();
    this.commit(row.selected ? value.filter((name) => name !== row.name) : [...value, row.name]);
  }

  private step(event: KeyboardEvent): void {
    const step = STEPS[event.key];
    if (step !== undefined) {
      event.preventDefault();
      this.move(this.active() + step);
    }
  }

  private move(index: number): void {
    const next = Math.max(0, Math.min(index, this.rows().length - 1));
    this.heldActive.set(next);
    const scroller = this.list()?.nativeElement;
    if (scroller === undefined) {
      return;
    }
    const top = next * ROW_HEIGHT;
    const height = SHOWN_ROWS * ROW_HEIGHT;
    if (top < scroller.scrollTop) {
      scroller.scrollTop = top;
    } else if (top + ROW_HEIGHT > scroller.scrollTop + height) {
      scroller.scrollTop = top + ROW_HEIGHT - height;
    }
  }
}
