import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { Router } from '@angular/router';
import { KeelI18n } from '@globalart/keel/client';
import { isIconName } from '@globalart/keel/forms';
import type { BootShortcut } from '@globalart/keel/meta';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import { PhxIconComponent, type PhxIconName } from '@globalart/phoenix-ui';
import { plainClick } from '../layout/layout.component';

export interface TileView {
  screen: string;
  label: string;
  icon: PhxIconName | null;
  url: string;
  badge: string | null;
}

@Component({
  selector: 'keel-home-tiles',
  imports: [PhxIconComponent],
  template: `
    @for (tile of views(); track tile.screen) {
      <a class="tile" [href]="tile.url" [attr.data-tile]="tile.screen" (click)="open($event, tile)">
        <span class="text">
          <span class="label">{{ tile.label }}</span>
          @if (tile.badge !== null) {
            <span class="badge" data-tile-badge>{{ tile.badge }}</span>
          }
        </span>
        @if (tile.icon !== null) {
          <phx-icon class="icon" [name]="tile.icon" [size]="20" color="muted" />
        }
      </a>
    }
  `,
  styles: `
    :host {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
      gap: 12px;
    }
    .tile {
      display: flex;
      flex-direction: column;
      justify-content: space-between;
      min-height: 84px;
      padding: 12px 14px;
      color: var(--phx-ink);
      text-decoration: none;
      background-color: var(--phx-surface);
      border-radius: 12px;
      outline: none;
    }
    @media (hover: hover) {
      .tile:hover {
        background-color: var(--phx-selected);
      }
    }
    .tile:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: 2px;
    }
    .text {
      display: flex;
      flex-direction: column;
      gap: 4px;
      align-items: flex-start;
    }
    .label {
      font: 500 15px/20px var(--phx-font-sans);
    }
    .badge {
      padding: 0 8px;
      font: var(--phx-text-14);
      background-color: var(--phx-warning-soft-strong);
      border-radius: var(--phx-radius-small);
    }
    .icon {
      align-self: flex-end;
    }
    @media (max-width: 640px) {
      .tile {
        min-height: 76px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeTilesComponent {
  readonly tiles = input.required<readonly BootShortcut[]>();
  readonly badges = input<ReadonlyMap<string, string>>(new Map());

  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);

  protected readonly views = computed<TileView[]>(() =>
    this.tiles().map((tile) => ({
      screen: tile.screen,
      label: this.i18n.t(tile.label),
      icon: isIconName(tile.icon) ? tile.icon : null,
      url: `/${SCREEN_PATH}/${tile.screen}`,
      badge: this.badges().get(tile.screen) ?? null,
    })),
  );

  protected open(event: MouseEvent, tile: TileView): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    void this.router.navigateByUrl(tile.url);
  }
}
