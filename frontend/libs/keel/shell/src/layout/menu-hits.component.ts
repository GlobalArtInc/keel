import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PHX_LABELS, PhxIconComponent } from '@globalart/phoenix-ui';
import type { MenuHit } from './area-view';

const FOUND_KEY = 'keel.shell.menu.found';

export interface HitClick {
  event: MouseEvent;
  hit: MenuHit;
}

@Component({
  selector: 'keel-menu-hits',
  imports: [PhxIconComponent],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (hits().length > 0) {
      <ul [attr.aria-label]="label()">
        @for (hit of hits(); track hit.area + hit.key) {
          <li>
            <a
              class="hit"
              data-phx-sidebar-item
              [class.first]="$first"
              [attr.data-hit]="hit.func"
              [href]="hit.url"
              (click)="openHit.emit({ event: $event, hit })"
            >
              @if (hit.icon; as icon) {
                <phx-icon [name]="icon" />
              }
              <span class="name">
                @for (part of hit.parts; track $index) {
                  @if (part.match) {
                    <mark>{{ part.text }}</mark>
                  } @else {
                    <ng-container>{{ part.text }}</ng-container>
                  }
                }
              </span>
              @if (hit.place) {
                <span class="place">{{ hit.place }}</span>
              }
            </a>
          </li>
        }
      </ul>
    } @else {
      <p role="status">{{ labels.nothingFound }}</p>
    }
  `,
  styles: `
    :host {
      display: block;
    }
    ul {
      padding: 0;
      margin: 0;
      list-style: none;
    }
    .hit {
      display: grid;
      grid-template-columns: 16px minmax(0, 1fr);
      column-gap: 8px;
      padding: 6px 9px;
      font: 400 14px / 18px var(--phx-font-sans);
      color: var(--phx-ink);
      text-decoration: none;
      border-radius: var(--phx-radius-medium);
      outline: none;
    }
    @media (hover: hover) {
      .hit:hover {
        background-color: var(--phx-surface-hover);
      }
    }
    .hit.first {
      background-color: var(--phx-selected);
    }
    .hit:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .name,
    .place {
      grid-column: 2;
      overflow-wrap: anywhere;
    }
    .place {
      font: 400 13px / 17px var(--phx-font-sans);
      color: var(--phx-ink-muted);
    }
    mark {
      color: inherit;
      background-color: var(--phx-accent-soft);
      border-radius: var(--phx-radius-tiny);
    }
    p {
      padding: 8px 9px;
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
})
export class KeelMenuHitsComponent {
  private readonly i18n = inject(KeelI18n);
  protected readonly labels = inject(PHX_LABELS);

  readonly hits = input.required<MenuHit[]>();
  readonly openHit = output<HitClick>();

  protected readonly label = computed(() => this.i18n.t(FOUND_KEY));
}
