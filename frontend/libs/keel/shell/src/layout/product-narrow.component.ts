import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  input,
  output,
  signal,
  viewChild,
  viewChildren,
  type ElementRef,
} from '@angular/core';
import { KeelCallError, KeelClient, KeelI18n } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import { describeError } from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxDropdownComponent,
  PhxDropdownTriggerDirective,
  PhxIconComponent,
  PhxLoaderComponent,
} from '@globalart/phoenix-ui';
import { readChoices, type ReadList } from './product-choices';
import {
  NARROW_ALL,
  NARROW_DEFAULT,
  NARROW_LIMIT,
  namesOf,
  narrowItems,
  valueOfNames,
  type NarrowItem,
  type NarrowView,
} from './product-narrow';

export const NARROW_PAGE = 100;
export const NARROW_SEARCH_DELAY = 250;

const WORDS = 'keel.shell.menu.';
const POPUP_WIDTH = 320;
const OPENING_KEYS: readonly string[] = ['ArrowDown', 'ArrowUp'];

interface NarrowOption extends NarrowItem {
  mode: boolean;
  selected: boolean;
  locked: boolean;
}

interface KnownList {
  scope: string;
  list: ReadList;
}

@Component({
  selector: 'keel-product-narrow',
  imports: [
    PhxButtonComponent,
    PhxDropdownComponent,
    PhxDropdownTriggerDirective,
    PhxIconComponent,
    PhxLoaderComponent,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <button
      type="button"
      class="narrow"
      [class.chosen]="view().value !== ''"
      [class.dimmed]="view().dimmed"
      [phxDropdownTrigger]="popup"
      [attr.aria-label]="triggerName()"
      [title]="triggerName()"
      (keydown)="openByArrow($event, popup)"
    >
      <phx-icon name="layers" />
      <span class="text">{{ summary() }}</span>
      <phx-icon class="arrows" name="chevrons-up-down" />
    </button>
    <phx-dropdown
      #popup
      trapFocus
      [label]="view().label"
      [minWidth]="popupWidth"
      [maxWidth]="popupWidth"
      (opened)="open()"
      (closed)="close()"
    >
      <div class="panel">
        <div class="search">
          <phx-icon name="search" />
          <input
            #field
            cdkFocusInitial
            type="text"
            autocomplete="off"
            spellcheck="false"
            [placeholder]="words().search"
            [attr.aria-label]="words().search"
            [value]="query()"
            (input)="type(field.value)"
            (keydown)="leaveSearch($event)"
          />
          @if (refreshing()) {
            <phx-loader [size]="16" [label]="words().loading" />
          }
        </div>
        @if (found().length > 0) {
          <button type="button" class="found" [disabled]="tooMany()" (click)="selectFound()">
            {{ selectFoundText() }}
          </button>
        }
        <div
          class="list"
          role="listbox"
          aria-multiselectable="true"
          [attr.aria-label]="view().label"
        >
          @for (option of options(); track option.mode + option.value; let index = $index) {
            <button
              #row
              type="button"
              role="option"
              class="option"
              [class.mode]="option.mode"
              [attr.data-value]="option.value"
              [attr.aria-selected]="option.selected"
              [attr.aria-disabled]="option.locked ? 'true' : null"
              [tabindex]="index === current() ? 0 : -1"
              (focus)="active.set(index)"
              (click)="toggle(option)"
              (keydown)="move($event, index)"
            >
              <span class="mark" aria-hidden="true">
                @if (option.selected && !option.mode) {
                  <phx-icon name="check" />
                }
              </span>
              <span class="text">{{ option.label }}</span>
              @if (option.gone) {
                <span class="tag gone">{{ words().gone }}</span>
              }
              @if (option.tag; as tag) {
                <span class="tag">{{ tag }}</span>
              }
              @if (option.hint; as hint) {
                <span class="hint">{{ hint }}</span>
              }
            </button>
          }
        </div>
        @if (failure(); as failure) {
          <div class="note" role="alert">{{ failure }}</div>
        } @else if (loading() && !refreshing()) {
          <div class="note" role="status">{{ words().loading }}</div>
        } @else if (nothing()) {
          <div class="note" role="status">{{ words().nothing }}</div>
        }
        @if (full()) {
          <div class="note" role="status">{{ words().limit }}</div>
        }
        <div class="foot">
          <button phxButton="primary" type="button" data-action="show" (click)="show(popup)">
            {{ showText() }}
          </button>
          <button phxButton type="button" data-action="clear" (click)="draft.set('')">
            {{ words().clear }}
          </button>
          <span class="count">{{ countText() }}</span>
        </div>
      </div>
    </phx-dropdown>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-width: 0;
    }
    .narrow {
      display: flex;
      flex-shrink: 0;
      gap: 8px;
      align-items: center;
      min-width: 0;
      height: 32px;
      padding: 0 8px 0 10px;
      margin-bottom: 8px;
      font: var(--phx-text-14);
      color: inherit;
      cursor: pointer;
      background-color: var(--phx-surface);
      border: 1px solid var(--phx-line-strong);
      border-radius: var(--phx-radius-medium);
      outline: none;
    }
    .narrow.chosen {
      background-color: var(--phx-selected);
      border-color: var(--phx-accent);
    }
    .narrow.dimmed {
      color: var(--phx-ink-muted);
      background-color: transparent;
      border-style: dashed;
    }
    .narrow:focus-visible,
    .found:focus-visible,
    .option:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    phx-icon {
      flex-shrink: 0;
    }
    .text {
      flex: 1;
      min-width: 0;
      overflow: hidden;
      text-align: left;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .panel {
      display: flex;
      flex-direction: column;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    .search {
      display: flex;
      gap: 8px;
      align-items: center;
      height: 36px;
      padding: 0 10px;
      margin: 8px 8px 4px;
      border: 1px solid var(--phx-line-strong);
      border-radius: var(--phx-radius-medium);
    }
    .search:focus-within {
      border-color: var(--phx-accent);
    }
    .search input {
      flex: 1;
      min-width: 0;
      font: inherit;
      color: inherit;
      background: none;
      border: 0;
      outline: none;
    }
    .list {
      max-height: min(352px, calc(100dvh - 320px));
      min-height: 96px;
      overflow-y: auto;
    }
    .found,
    .option {
      display: flex;
      flex-shrink: 0;
      gap: 10px;
      align-items: center;
      width: 100%;
      min-height: 32px;
      padding: 0 16px;
      font: var(--phx-text-14);
      color: inherit;
      text-align: left;
      cursor: pointer;
      background: none;
      border: 0;
    }
    .found {
      color: var(--phx-accent-text);
    }
    @media (hover: hover) {
      .found:hover,
      .option:hover {
        background-color: var(--phx-surface-hover);
      }
    }
    .option[aria-selected='true'] {
      background-color: var(--phx-selected);
    }
    .found:disabled,
    .option[aria-disabled='true'] {
      color: var(--phx-ink-disabled);
      cursor: not-allowed;
    }
    .option.mode + .option:not(.mode) {
      border-top: 1px solid var(--phx-line);
    }
    .mark {
      display: flex;
      flex-shrink: 0;
      align-items: center;
      justify-content: center;
      width: 16px;
      height: 16px;
      border: 1px solid var(--phx-line-strong);
      border-radius: 4px;
    }
    .mode .mark {
      border-radius: 50%;
    }
    .option[aria-selected='true'] .mark {
      color: var(--phx-accent);
      border-color: var(--phx-accent);
    }
    .option.mode[aria-selected='true'] .mark {
      border-width: 5px;
    }
    .tag {
      padding: 0 8px;
      font: var(--phx-text-13);
      color: var(--phx-ink-muted);
      background-color: var(--phx-surface);
      border-radius: var(--phx-radius-medium);
    }
    .gone {
      color: var(--phx-warning);
    }
    .hint,
    .count {
      font: var(--phx-text-13);
      color: var(--phx-ink-muted);
      white-space: nowrap;
    }
    .note {
      padding: 6px 16px;
      color: var(--phx-ink-muted);
    }
    .foot {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      align-items: center;
      padding: 8px;
      border-top: 1px solid var(--phx-line);
    }
    .count {
      margin-left: auto;
    }
    :host-context(phx-sidebar.compact) .narrow .text,
    :host-context(phx-sidebar.compact) .arrows {
      display: none;
    }
    :host-context(phx-sidebar.compact) .narrow {
      justify-content: center;
      padding: 0;
    }
  `,
})
export class KeelProductNarrowComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);

  readonly view = input.required<NarrowView>();
  readonly apply = output<string>();

  protected readonly popupWidth = POPUP_WIDTH;
  protected readonly draft = signal(NARROW_DEFAULT);
  protected readonly query = signal('');
  protected readonly active = signal(0);
  private readonly pinned = signal<readonly string[]>([]);
  private readonly known = signal<KnownList | null>(null);
  private readonly searched = signal<ReadList | null>(null);
  private readonly reading = signal(false);
  private readonly searching = signal(false);
  private readonly searchField = viewChild<ElementRef<HTMLInputElement>>('field');
  private readonly buttons = viewChildren<ElementRef<HTMLButtonElement>>('row');
  private reads = 0;
  private searches = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  private readonly base = computed(() => {
    const known = this.known();
    return known !== null && known.scope === this.view().scopeValue ? known.list : null;
  });
  private readonly names = computed(() => namesOf(this.draft()));
  private readonly items = computed(() =>
    narrowItems(this.searched() ?? this.base(), this.base(), this.pinned(), this.query()),
  );
  protected readonly options = computed((): NarrowOption[] => {
    const draft = this.draft();
    const names = new Set(this.names());
    const full = names.size >= NARROW_LIMIT;
    const modes =
      this.query() === ''
        ? [this.modeOf(NARROW_DEFAULT, 'narrow_default'), this.modeOf(NARROW_ALL, 'narrow_all')]
        : [];
    return [
      ...modes.map((item) => ({
        ...item,
        mode: true,
        selected: draft === item.value,
        locked: false,
      })),
      ...this.items().map((item) => ({
        ...item,
        tag: item.tag === null ? null : this.i18n.t(item.tag),
        mode: false,
        selected: names.has(item.value),
        locked: full && !names.has(item.value),
      })),
    ];
  });
  protected readonly current = computed(() =>
    Math.min(this.active(), Math.max(this.options().length - 1, 0)),
  );
  protected readonly found = computed(() =>
    this.query().trim() === ''
      ? []
      : this.items()
          .filter((item) => !item.gone)
          .map((item) => item.value),
  );
  private readonly union = computed(() => [...new Set([...this.names(), ...this.found()])]);
  protected readonly tooMany = computed(() => this.union().length > NARROW_LIMIT);
  protected readonly full = computed(() => this.names().length >= NARROW_LIMIT || this.tooMany());
  protected readonly loading = computed(() => this.reading() || this.searching());
  protected readonly refreshing = computed(() => this.loading() && this.items().length > 0);
  protected readonly nothing = computed(
    () => this.items().length === 0 && (this.query() !== '' || this.base() !== null),
  );
  protected readonly failure = computed(() => {
    const failure = (this.searched() ?? this.base())?.failure ?? null;
    return failure === null ? null : describeError(this.i18n, failure);
  });
  protected readonly words = computed(() => ({
    search: this.word('narrow_search'),
    gone: this.word('narrow_gone'),
    loading: this.word('narrow_loading'),
    nothing: this.word('narrow_nothing'),
    clear: this.word('narrow_clear'),
    limit: this.word('narrow_limit', { limit: NARROW_LIMIT }),
  }));
  protected readonly summary = computed(() => {
    const value = this.view().value;
    if (value === NARROW_DEFAULT) {
      return this.word('narrow_default');
    }
    if (value === NARROW_ALL) {
      return this.word('narrow_all');
    }
    const [first, ...rest] = namesOf(value);
    return rest.length === 0 ? first : `${first} +${rest.length}`;
  });
  protected readonly triggerName = computed(() => `${this.view().label}: ${this.summary()}`);
  protected readonly selectFoundText = computed(() =>
    this.word('narrow_select_found', { count: this.found().length }),
  );
  protected readonly showText = computed(() => {
    const count = this.names().length;
    return count === 0 ? this.word('narrow_show') : this.word('narrow_show_count', { count });
  });
  protected readonly countText = computed(() => {
    const count = this.names().length;
    const total = this.base()?.total ?? null;
    if (count === 0) {
      return '';
    }
    return total === null
      ? this.word('narrow_chosen', { count })
      : this.word('narrow_chosen_of', { count, total });
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => this.close());
  }

  protected openByArrow(event: KeyboardEvent, popup: PhxDropdownComponent): void {
    if (!OPENING_KEYS.includes(event.key)) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    popup.show();
  }

  protected open(): void {
    this.draft.set(this.view().value);
    this.pinned.set(namesOf(this.view().value));
    this.query.set('');
    this.searched.set(null);
    this.active.set(0);
    void this.read();
  }

  protected close(): void {
    this.reads += 1;
    this.dropSearch();
    this.reading.set(false);
  }

  protected type(query: string): void {
    this.query.set(query);
    this.pinned.set(this.names());
    this.active.set(0);
    this.dropSearch();
    this.searched.set(null);
    const base = this.base();
    if (query.trim() === '' || base === null || base.complete || base.failure !== null) {
      return;
    }
    this.searching.set(true);
    this.timer = setTimeout(() => void this.search(query.trim()), NARROW_SEARCH_DELAY);
  }

  protected toggle(option: NarrowOption): void {
    if (option.mode) {
      this.draft.set(option.value);
      return;
    }
    const names = this.names();
    if (names.includes(option.value)) {
      this.draft.set(valueOfNames(names.filter((name) => name !== option.value)));
    } else if (!option.locked) {
      this.draft.set(valueOfNames([...names, option.value]));
    }
  }

  protected selectFound(): void {
    if (!this.tooMany()) {
      this.draft.set(valueOfNames(this.union()));
    }
  }

  protected show(popup: PhxDropdownComponent): void {
    const value = this.draft();
    popup.hide('select');
    this.apply.emit(value);
  }

  protected leaveSearch(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      this.focusOption(0);
    }
  }

  protected move(event: KeyboardEvent, index: number): void {
    const last = this.options().length - 1;
    const targets: Record<string, number> = {
      ArrowDown: Math.min(index + 1, last),
      ArrowUp: index - 1,
      Home: 0,
      End: last,
    };
    if (!Object.hasOwn(targets, event.key)) {
      return;
    }
    event.preventDefault();
    const target = targets[event.key];
    if (target < 0) {
      this.searchField()?.nativeElement.focus();
    } else {
      this.focusOption(target);
    }
  }

  private focusOption(index: number): void {
    const button = this.buttons()[index]?.nativeElement;
    if (button !== undefined) {
      this.active.set(index);
      button.focus();
    }
  }

  private modeOf(value: string, key: string): NarrowItem {
    return { value, label: this.word(key), hint: null, tag: null, gone: false };
  }

  private word(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(`${WORDS}${key}`, params);
  }

  private dropSearch(): void {
    this.searches += 1;
    this.searching.set(false);
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private async read(): Promise<void> {
    const turn = ++this.reads;
    const scope = this.view().scopeValue;
    this.reading.set(true);
    const list = await this.ask('');
    if (turn === this.reads) {
      this.known.set({ scope, list });
      this.reading.set(false);
      if (this.query() !== '') {
        this.type(this.query());
      }
    }
  }

  private async search(query: string): Promise<void> {
    const turn = this.searches;
    const list = await this.ask(query);
    if (turn === this.searches) {
      this.searched.set(list);
      this.searching.set(false);
    }
  }

  private ask(search: string): Promise<ReadList> {
    const { func, scopeParam, scopeValue } = this.view();
    const query = { search, scope: { [scopeParam]: scopeValue }, limit: NARROW_PAGE };
    return readChoices(this.client, func, query).catch((error: unknown): ReadList => ({
      choices: [],
      complete: false,
      failure: error instanceof KeelCallError ? error.error : unreachable(error),
      total: null,
    }));
  }
}
