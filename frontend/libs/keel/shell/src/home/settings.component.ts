import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconButtonComponent,
} from '@globalart/phoenix-ui';
import { refreshChoices } from './layout';

const SETTINGS_KEY = 'keel.shell.home.settings';
const REFRESH_KEY = 'keel.shell.home.refresh.title';
const REFRESH_OFF_KEY = 'keel.shell.home.refresh.off';
const REFRESH_PRESET_PREFIX = 'keel.shell.home.refresh.s';
const REFRESH_EVERY_KEY = 'keel.shell.home.refresh.every';
const TILES_KEY = 'keel.shell.home.tiles';
const CARDS_KEY = 'keel.shell.home.cards';
const RESTORE_KEY = 'keel.shell.home.restore';
const PRESET_LABELS: readonly number[] = [10, 30, 60, 300, 900, 3600];

export interface ToggleChoice {
  id: string;
  label: string;
  shown: boolean;
}

export interface RefreshOption {
  seconds: number;
  label: string;
}

@Component({
  selector: 'keel-home-settings',
  imports: [
    PhxIconButtonComponent,
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
  ],
  template: `
    <button
      #trigger
      phxIconButton
      type="button"
      icon="ellipsis-vertical"
      data-action="home-settings"
      [label]="settingsLabel()"
      [title]="settingsLabel()"
      [active]="menu.open()"
      [phxDropdownTrigger]="menu"
    ></button>
    <phx-dropdown #menu [anchor]="trigger" menu align="end" [label]="settingsLabel()">
      <div role="group" [attr.aria-label]="refreshTitle()">
        <p class="heading" aria-hidden="true">{{ refreshTitle() }}</p>
        @for (option of options(); track option.seconds) {
          <phx-dropdown-item
            role="menuitemradio"
            [selected]="option.seconds === refresh()"
            [attr.aria-checked]="option.seconds === refresh()"
            [attr.data-refresh]="option.seconds"
            (select)="menu.select(); chooseRefresh.emit(option.seconds)"
          >
            {{ option.label }}
          </phx-dropdown-item>
        }
      </div>
      @if (tiles().length > 0) {
        <div role="group" [attr.aria-label]="tilesTitle()">
          <p class="heading" aria-hidden="true">{{ tilesTitle() }}</p>
          @for (tile of tiles(); track tile.id) {
            <phx-dropdown-item
              role="menuitemcheckbox"
              [selected]="tile.shown"
              [attr.aria-checked]="tile.shown"
              [attr.data-tile]="tile.id"
              (select)="menu.select(); toggleTile.emit(tile.id)"
            >
              {{ tile.label }}
            </phx-dropdown-item>
          }
        </div>
      }
      @if (cards().length > 0) {
        <div role="group" [attr.aria-label]="cardsTitle()">
          <p class="heading" aria-hidden="true">{{ cardsTitle() }}</p>
          @for (card of cards(); track card.id) {
            <phx-dropdown-item
              role="menuitemcheckbox"
              [selected]="card.shown"
              [attr.aria-checked]="card.shown"
              [attr.data-card]="card.id"
              (select)="menu.select(); toggleCard.emit(card.id)"
            >
              {{ card.label }}
            </phx-dropdown-item>
          }
          <phx-dropdown-item
            data-action="restore"
            icon="eye"
            [disabled]="!anyHidden()"
            (select)="menu.select(); restoreCards.emit()"
          >
            {{ restoreLabel() }}
          </phx-dropdown-item>
        </div>
      }
    </phx-dropdown>
  `,
  styles: `
    :host {
      display: inline-flex;
    }
    .heading {
      margin: 0;
      padding: 10px 16px 4px;
      font: var(--phx-text-12);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeSettingsComponent {
  readonly refresh = input.required<number>();
  readonly tiles = input<readonly ToggleChoice[]>([]);
  readonly cards = input<readonly ToggleChoice[]>([]);

  readonly chooseRefresh = output<number>();
  readonly toggleTile = output<string>();
  readonly toggleCard = output<string>();
  readonly restoreCards = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly settingsLabel = computed(() => this.i18n.t(SETTINGS_KEY));
  protected readonly refreshTitle = computed(() => this.i18n.t(REFRESH_KEY));
  protected readonly tilesTitle = computed(() => this.i18n.t(TILES_KEY));
  protected readonly cardsTitle = computed(() => this.i18n.t(CARDS_KEY));
  protected readonly restoreLabel = computed(() => this.i18n.t(RESTORE_KEY));
  protected readonly anyHidden = computed(() => this.cards().some((card) => !card.shown));
  protected readonly options = computed<RefreshOption[]>(() =>
    refreshChoices(this.refresh()).map((seconds) => ({ seconds, label: this.labelOf(seconds) })),
  );

  private labelOf(seconds: number): string {
    if (seconds === 0) {
      return this.i18n.t(REFRESH_OFF_KEY);
    }
    return PRESET_LABELS.includes(seconds)
      ? this.i18n.t(`${REFRESH_PRESET_PREFIX}${seconds}`)
      : this.i18n.t(REFRESH_EVERY_KEY, { seconds });
  }
}
