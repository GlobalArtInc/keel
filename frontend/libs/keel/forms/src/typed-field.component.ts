import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  afterNextRender,
  computed,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  viewChild,
} from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import {
  PHX_LABELS,
  PhxDropdownComponent,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxTextButtonComponent,
  type PhxDropdownCloseReason,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-typed-field',
  imports: [
    ReactiveFormsModule,
    PhxInputComponent,
    PhxDropdownComponent,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxTextButtonComponent,
  ],
  template: `
    <phx-input
      [class.open]="list.open()"
      [formControl]="control()"
      [placeholder]="placeholder()"
      [required]="required()"
      [error]="error()"
      (keydown)="onInputKeydown($event)"
      (input)="forgetNextPage()"
      width="full"
    >
      @if (loading()) {
        <phx-loader phxSuffix [size]="16" [label]="labels.loading" />
      }
      <button
        phxSuffix
        phxIconButton
        class="toggle"
        type="button"
        [icon]="list.open() ? 'chevron-up' : 'chevron-down'"
        [label]="buttonLabel()"
        [title]="buttonLabel()"
        [active]="list.open()"
        [disabled]="disabled()"
        aria-haspopup="listbox"
        [attr.aria-expanded]="list.open()"
        (mousedown)="$event.preventDefault()"
        (click)="list.toggle()"
      ></button>
    </phx-input>
    <phx-dropdown
      #list
      anchorWidth
      popupClass="keel-typed-popup"
      [anchor]="box()"
      [label]="listName()"
      (opened)="opened.emit()"
      (closed)="onClosed($event)"
    >
      <div
        #panel
        class="panel"
        tabindex="-1"
        (keydown)="onPanelKeydown($event)"
        (mousedown)="$event.preventDefault()"
      >
        <div class="list" role="listbox" [attr.aria-label]="listName()">
          @for (choice of choices(); track choice.value) {
            <button
              class="option"
              type="button"
              role="option"
              [attr.aria-selected]="choice.value === value()"
              (click)="choose(choice.value)"
            >
              @if (choice.value === value()) {
                <phx-icon class="option__check" name="check" color="accent" [size]="16" />
              }
              <span class="option__label">{{ choice.label }}</span>
              @if (choice.hint; as hint) {
                <span class="option__hint">{{ hint }}</span>
              }
            </button>
          }
        </div>
        @if (!choices().length) {
          <div class="empty" role="status">
            {{ loading() ? labels.loading : labels.nothingFound }}
          </div>
        } @else if (more() || appending()) {
          <div class="more">
            @if (appending()) {
              <phx-loader [size]="16" [label]="labels.loading" />
            } @else {
              <button
                phxTextButton="link"
                type="button"
                icon="chevron-down"
                [disabled]="loading()"
                (click)="requestNextPage()"
              >
                {{ labels.loadMore }}
              </button>
            }
          </div>
        }
      </div>
    </phx-dropdown>
  `,
  styles: `
    :host {
      display: block;
      width: 100%;
    }
    phx-input ::ng-deep .field__suffix {
      padding-right: 0;
    }
    phx-input.open ::ng-deep .field:not(.field_invalid) {
      --phx-field-line: var(--phx-accent);
      --phx-field-line-width: 2px;
    }
    .toggle {
      width: 38px;
      height: var(--phx-field-height, var(--phx-control-height));
      border-left: 1px solid var(--phx-line);
      border-radius: 0 var(--phx-radius-medium) var(--phx-radius-medium) 0;
    }
    ::ng-deep .phx-popup.keel-typed-popup {
      width: 100%;
    }
    .panel {
      padding: 8px 0;
      outline: none;
    }
    .list {
      max-height: 360px;
      overflow-y: auto;
      overscroll-behavior: contain;
    }
    .option {
      display: grid;
      grid-template-columns: 16px minmax(0, auto) minmax(0, 1fr);
      column-gap: 10px;
      align-items: center;
      width: 100%;
      min-height: var(--phx-control-height);
      padding: 0 15px;
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      text-align: left;
      background: transparent;
      border: 0;
      cursor: pointer;
    }
    @media (hover: hover) {
      .option:hover {
        background-color: var(--phx-surface-hover);
      }
    }
    .option:focus-visible,
    .option[aria-selected='true'] {
      background-color: var(--phx-surface-hover);
    }
    .option:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .option__check {
      grid-column: 1;
    }
    .option__label {
      grid-column: 2;
      overflow-wrap: anywhere;
    }
    .option__hint {
      grid-column: 3;
      justify-self: end;
      color: var(--phx-ink-muted);
      text-align: right;
      overflow-wrap: anywhere;
    }
    .empty {
      display: flex;
      align-items: center;
      min-height: var(--phx-control-height);
      padding: 0 15px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .more {
      display: flex;
      align-items: center;
      justify-content: center;
      min-height: var(--phx-control-height);
      padding: 0 15px;
      margin-top: 8px;
      border-top: 1px solid var(--phx-line);
    }
    @media (max-width: 640px) {
      .option {
        grid-template-columns: 16px minmax(0, 1fr);
        padding: 8px 15px;
      }
      .option__hint {
        grid-column: 2;
        justify-self: start;
        text-align: left;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelTypedFieldComponent {
  readonly control = input.required<FormControl<unknown>>();
  readonly value = input.required<unknown>();
  readonly placeholder = input.required<string | null>();
  readonly required = input.required<boolean>();
  readonly error = input.required<string | null>();
  readonly disabled = input.required<boolean>();
  readonly choices = input.required<PhxSelectOption<string>[]>();
  readonly loading = input.required<boolean>();
  readonly more = input.required<boolean>();
  readonly listName = input.required<string>();
  readonly buttonLabel = input.required<string>();

  readonly opened = output<void>();
  readonly chosen = output<string>();
  readonly loadMore = output<void>();

  protected readonly labels = inject(PHX_LABELS);
  protected readonly box = signal<Element | null>(null);

  private readonly nextPageAsked = linkedSignal<boolean, boolean>({
    source: () => this.loading(),
    computation: (loading, previous) => loading && (previous?.value ?? false),
  });
  protected readonly appending = computed(() => this.loading() && this.nextPageAsked());

  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly field = viewChild.required(PhxInputComponent);
  private readonly dropdown = viewChild.required(PhxDropdownComponent);
  private readonly panel = viewChild.required<ElementRef<HTMLElement>>('panel');

  constructor() {
    afterNextRender(() => this.box.set(this.host.nativeElement.querySelector('.field')));
  }

  protected choose(value: string): void {
    this.dropdown().hide('select');
    this.chosen.emit(value);
    this.field().focus();
  }

  protected requestNextPage(): void {
    this.nextPageAsked.set(true);
    this.loadMore.emit();
  }

  protected forgetNextPage(): void {
    this.nextPageAsked.set(false);
  }

  protected onClosed(reason: PhxDropdownCloseReason): void {
    this.forgetNextPage();
    if (reason === 'escape') {
      this.field().focus();
    }
  }

  protected onInputKeydown(event: KeyboardEvent): void {
    const list = this.dropdown();
    if (event.key === 'Tab' && list.open()) {
      list.hide();
      (event.target as HTMLElement).focus();
      return;
    }
    if (event.key !== 'ArrowDown' || this.disabled()) {
      return;
    }
    event.preventDefault();
    if (!list.open()) {
      list.show();
      return;
    }
    const buttons = this.buttons();
    const current = buttons.find((button) => button.getAttribute('aria-selected') === 'true');
    (current ?? buttons[0])?.focus();
  }

  protected onPanelKeydown(event: KeyboardEvent): void {
    if (event.key === 'Tab') {
      this.dropdown().hide();
      this.field().focus();
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') {
      return;
    }
    event.preventDefault();
    const buttons = this.buttons();
    const step = event.key === 'ArrowDown' ? 1 : -1;
    buttons[buttons.indexOf(event.target as HTMLElement) + step]?.focus();
  }

  private buttons(): HTMLElement[] {
    return [...this.panel().nativeElement.querySelectorAll<HTMLElement>('button')];
  }
}
