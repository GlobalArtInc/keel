import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  output,
  viewChildren,
  type ElementRef,
} from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxIconComponent, PhxLayoutState } from '@globalart/phoenix-ui';
import type { AreaLink } from './area-view';
import { markImage } from './brand.component';
import type { BrandView } from './sidebar';

const WORDS = 'keel.shell.areas.';
const HOME_TITLE_KEY = 'keel.shell.home.title';
const COUNT_LIMIT = 99;

export interface AreaClick {
  event: MouseEvent;
  area: AreaLink;
}

interface AreaRow {
  area: AreaLink;
  count: string | null;
  said: string | null;
}

@Component({
  selector: 'keel-areas',
  imports: [PhxIconComponent],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <a
      class="sign"
      data-home
      href="/"
      [attr.aria-label]="homeLabel()"
      [attr.aria-current]="home() ? 'page' : null"
      (click)="openHome.emit($event)"
    >
      @if (image(); as image) {
        <span class="glyph" aria-hidden="true" [style.--keel-brand-mark]="image"></span>
      } @else {
        <span class="mark" aria-hidden="true">{{ brand().initial }}</span>
      }
    </a>
    <nav [attr.aria-label]="label()" (mouseleave)="leaveAreas.emit()">
      @for (row of rows(); track row.area.id) {
        @if (row.area.divided) {
          <hr aria-hidden="true" />
        }
        <a
          #link
          class="area"
          [href]="row.area.url"
          [attr.data-area]="row.area.id"
          [class.current]="row.area.current"
          [class.shown]="row.area.shown"
          [attr.aria-current]="row.area.current ? 'true' : null"
          [title]="row.area.label"
          (click)="openArea.emit({ event: $event, area: row.area })"
          (mouseenter)="reachArea.emit(row.area.id)"
          (keydown)="move($event, $index)"
        >
          <phx-icon [name]="row.area.icon ?? 'component'" [size]="24" />
          <span class="label">{{ row.area.label }}</span>
          @if (row.count !== null) {
            <span class="count" aria-hidden="true">{{ row.count }}</span>
            <span class="said phx-visually-hidden">{{ row.said }}</span>
          }
        </a>
      }
    </nav>
  `,
  styles: `
    :host {
      box-sizing: border-box;
      display: flex;
      flex-direction: column;
      flex-shrink: 0;
      width: 100px;
      height: 100%;
      min-height: 0;
      padding: 12px 4px 14px;
      background-color: var(--phx-ground);
    }
    .sign {
      display: grid;
      flex-shrink: 0;
      place-items: center;
      height: 30px;
      margin-bottom: 14px;
      text-decoration: none;
      border-radius: var(--phx-radius-medium);
      outline: none;
    }
    .glyph {
      width: 20px;
      height: 20px;
      background: var(--phx-accent);
      mask-image: var(--keel-brand-mark);
      mask-repeat: no-repeat;
      mask-position: center;
      mask-size: contain;
    }
    .mark {
      display: inline-grid;
      place-items: center;
      width: 28px;
      height: 28px;
      font: var(--phx-heading-14);
      color: var(--phx-ink-on-status);
      background-color: var(--phx-accent);
      border-radius: var(--phx-radius-medium);
    }
    nav {
      display: flex;
      flex: 1;
      flex-direction: column;
      gap: 3px;
      min-height: 0;
      overflow-y: auto;
      scrollbar-width: none;
    }
    nav::-webkit-scrollbar {
      display: none;
    }
    hr {
      flex-shrink: 0;
      margin: 7px 8px;
      border: 0;
      border-top: 1px solid var(--phx-line);
    }
    .area {
      position: relative;
      display: flex;
      flex-direction: column;
      flex-shrink: 0;
      gap: 3px;
      align-items: center;
      justify-content: center;
      height: 60px;
      font: 500 14px / 18px var(--phx-font-sans);
      color: color-mix(in srgb, var(--phx-ink) 82%, var(--phx-ink-muted));
      text-decoration: none;
      border-radius: calc(var(--phx-radius-large) - 2px);
      outline: none;
    }
    @media (hover: hover) {
      .area:hover {
        color: var(--phx-ink);
        background-color: var(--phx-surface-hover);
      }
    }
    .area.shown {
      color: var(--phx-ink);
      background-color: var(--phx-selected);
    }
    .area.shown phx-icon {
      color: var(--phx-accent);
    }
    .area.current:not(.shown)::after {
      position: absolute;
      top: 7px;
      left: calc(50% + 18px);
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-accent);
      border-radius: var(--phx-radius-full);
    }
    .area.current:not(.shown):has(.count)::after {
      top: 22px;
    }
    .sign:focus-visible,
    .area:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .label {
      max-width: 100%;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .count {
      position: absolute;
      top: 3px;
      left: calc(50% + 5px);
      box-sizing: border-box;
      min-width: 16px;
      height: 16px;
      padding: 0 4px;
      font: 600 12px / 16px var(--phx-font-sans);
      color: var(--phx-ink);
      text-align: center;
      background-color: var(--phx-warning-soft-strong);
      border-radius: var(--phx-radius-full);
    }
    :host(.mobile) {
      visibility: hidden;
      width: 100px;
      padding-top: 16px;
      border-right: 1px solid var(--phx-line);
      transform: translateX(-100%);
      transition:
        transform var(--phx-sidebar-transition, 300ms ease-in-out),
        visibility 0ms var(--phx-sidebar-transition, 300ms);
    }
    :host(.mobile.open) {
      visibility: visible;
      pointer-events: auto;
      transform: none;
      transition-delay: 0ms;
    }
    :host(.mobile) .area {
      height: 62px;
    }
  `,
  host: {
    '[class.mobile]': 'state.mobile()',
    '[class.open]': 'state.mobile() && state.sidebarOpen()',
  },
})
export class KeelAreasComponent {
  private readonly i18n = inject(KeelI18n);
  protected readonly state = inject(PhxLayoutState);

  readonly areas = input.required<AreaLink[]>();
  readonly brand = input.required<BrandView>();
  readonly home = input.required<boolean>();
  readonly openArea = output<AreaClick>();
  readonly openHome = output<MouseEvent>();
  readonly reachArea = output<string>();
  readonly leaveAreas = output<void>();

  private readonly links = viewChildren<ElementRef<HTMLAnchorElement>>('link');

  protected readonly label = computed(() => this.i18n.t(`${WORDS}label`));
  protected readonly homeLabel = computed(() => this.i18n.t(HOME_TITLE_KEY));
  protected readonly image = computed(() => {
    const mark = this.brand().mark;
    return mark === null ? null : markImage(mark);
  });
  protected readonly rows = computed(() =>
    this.areas().map((area): AreaRow => {
      const problems = area.badge ?? 0;
      if (problems === 0) {
        return { area, count: null, said: null };
      }
      return {
        area,
        count: problems > COUNT_LIMIT ? `${COUNT_LIMIT}+` : String(problems),
        said: this.i18n.t(`${WORDS}problems`, { count: problems }),
      };
    }),
  );

  protected move(event: KeyboardEvent, index: number): void {
    const count = this.links().length;
    const targets: Record<string, number> = {
      ArrowDown: (index + 1) % count,
      ArrowUp: (index + count - 1) % count,
      Home: 0,
      End: count - 1,
    };
    if (!Object.hasOwn(targets, event.key)) {
      return;
    }
    event.preventDefault();
    this.links()[targets[event.key]]?.nativeElement.focus();
  }
}
