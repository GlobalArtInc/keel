import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconComponent,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import type { SwitcherLink, SwitcherView } from './product-menu';
import { KeelProductNarrowComponent } from './product-narrow.component';

export const MENU_ALL_KEY = 'keel.shell.menu.all';
export const MENU_NONE_KEY = 'keel.shell.menu.none';

const POPUP_MAX_WIDTH = 320;
const OPENING_KEYS: readonly string[] = ['ArrowDown', 'ArrowUp'];

@Component({
  selector: 'keel-product-head',
  imports: [
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxIconComponent,
    KeelProductNarrowComponent,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <button
      type="button"
      class="back"
      data-phx-sidebar-item
      [title]="allLabel()"
      (click)="back.emit($event.detail === 0)"
    >
      <phx-icon name="arrow-left" />
      <span class="text">{{ allLabel() }}</span>
    </button>
    <div class="name" [title]="name()">
      @if (icon(); as icon) {
        <phx-icon [name]="icon" />
      }
      <span class="text">{{ name() }}</span>
    </div>
    @if (switcher(); as switcher) {
      <button
        type="button"
        class="pick"
        [phxDropdownTrigger]="list"
        [attr.aria-label]="pickName()"
        [title]="pickName()"
        (keydown)="openByArrow($event, list)"
      >
        <span class="dot" [attr.data-tone]="switcher.chosen?.tone ?? 'neutral'"></span>
        <span class="text">{{ switcher.chosen?.label ?? switcher.label }}</span>
        <phx-icon class="arrows" name="chevrons-up-down" />
      </button>
      @if (switcher.narrow; as narrow) {
        <keel-product-narrow [view]="narrow" (apply)="narrowTo.emit($event)" />
      }
      <phx-dropdown
        #list
        menu
        [label]="switcher.label"
        [maxWidth]="popupWidth"
        (opened)="listed.emit()"
      >
        @for (choice of switcher.choices; track choice.value) {
          <phx-dropdown-item
            class="choice"
            role="menuitemradio"
            [attr.data-choice]="choice.value"
            [attr.aria-checked]="choice.value === switcher.value"
            [hint]="choice.hint ?? null"
            (select)="pick(list, choice.value)"
          >
            <span class="dot" [attr.data-tone]="choice.tone ?? 'neutral'"></span>
            {{ choice.label }}
          </phx-dropdown-item>
        }
        @if (switcher.failure; as failure) {
          <div class="note" role="alert">{{ failure }}</div>
        } @else if (switcher.empty) {
          <div class="note" role="status">{{ noneLabel() }}</div>
        }
        @if (switcher.links.length > 0) {
          <div class="line" role="separator"></div>
          @for (link of switcher.links; track link.kind) {
            <phx-dropdown-item
              [icon]="link.icon"
              [attr.data-link]="link.kind"
              (select)="visit(list, link)"
            >
              {{ link.label }}
            </phx-dropdown-item>
          }
        }
      </phx-dropdown>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-shrink: 0;
      flex-direction: column;
      min-width: 0;
    }
    .back,
    .name,
    .pick {
      display: flex;
      flex-shrink: 0;
      gap: 8px;
      align-items: center;
      min-width: 0;
      height: 32px;
      padding: 0 10px;
      font: var(--phx-text-14);
      color: inherit;
    }
    .back {
      color: var(--phx-ink-muted);
      cursor: pointer;
      border-radius: var(--phx-radius-full);
      outline: none;
    }
    .back:hover,
    .back:focus-visible {
      background-color: var(--phx-surface);
    }
    .back:focus-visible,
    .pick:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .name {
      margin: 4px 0;
      font: var(--phx-heading-14);
    }
    .name phx-icon {
      color: var(--phx-accent);
    }
    .pick {
      padding: 0 8px 0 10px;
      margin-bottom: 8px;
      cursor: pointer;
      background-color: var(--phx-surface);
      border: 1px solid var(--phx-line-strong);
      border-radius: var(--phx-radius-medium);
      outline: none;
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
    .dot {
      display: inline-block;
      flex-shrink: 0;
      width: 8px;
      height: 8px;
      background-color: var(--phx-ink-muted);
      border-radius: 50%;
    }
    .dot[data-tone='success'] {
      background-color: var(--phx-success);
    }
    .dot[data-tone='warning'] {
      background-color: var(--phx-warning);
    }
    .dot[data-tone='danger'] {
      background-color: var(--phx-danger);
    }
    .dot[data-tone='info'] {
      background-color: var(--phx-info);
    }
    .choice .dot {
      margin-right: 9px;
    }
    .choice[aria-checked='true'] {
      background-color: var(--phx-selected);
    }
    .line {
      height: 1px;
      margin: 4px 0;
      background-color: var(--phx-line);
    }
    .note {
      max-width: 320px;
      padding: 6px 16px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    :host-context(phx-sidebar.compact) .text,
    :host-context(phx-sidebar.compact) .arrows {
      display: none;
    }
    :host-context(phx-sidebar.compact) .pick {
      justify-content: center;
      padding: 0;
    }
  `,
})
export class KeelProductHeadComponent {
  private readonly i18n = inject(KeelI18n);

  readonly name = input.required<string>();
  readonly icon = input<PhxIconName | null>(null);
  readonly switcher = input<SwitcherView | null>(null);
  readonly back = output<boolean>();
  readonly listed = output<void>();
  readonly choose = output<string>();
  readonly follow = output<SwitcherLink>();
  readonly narrowTo = output<string>();

  protected readonly popupWidth = POPUP_MAX_WIDTH;
  protected readonly allLabel = computed(() => this.i18n.t(MENU_ALL_KEY));
  protected readonly noneLabel = computed(() => this.i18n.t(MENU_NONE_KEY));
  protected readonly pickName = computed(() => {
    const switcher = this.switcher();
    if (switcher === null) {
      return '';
    }
    return switcher.chosen === null
      ? switcher.label
      : `${switcher.label}: ${switcher.chosen.label}`;
  });

  protected openByArrow(event: KeyboardEvent, list: PhxDropdownComponent): void {
    if (!OPENING_KEYS.includes(event.key)) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    list.show();
  }

  protected pick(list: PhxDropdownComponent, value: string): void {
    list.hide('select');
    this.choose.emit(value);
  }

  protected visit(list: PhxDropdownComponent, link: SwitcherLink): void {
    list.hide('select');
    this.follow.emit(link);
  }
}
