import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  input,
  model,
  output,
  signal,
  untracked,
} from '@angular/core';
import {
  PHX_LABELS,
  PhxBrandLogoComponent,
  PhxIconButtonComponent,
  PhxLayoutState,
  PhxSidebarSearchComponent,
} from '@globalart/phoenix-ui';
import { KeelBrandComponent, markImage } from './brand.component';
import type { BrandView } from './sidebar';

@Component({
  selector: 'keel-menu-head',
  imports: [
    PhxBrandLogoComponent,
    PhxIconButtonComponent,
    PhxSidebarSearchComponent,
    KeelBrandComponent,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (name(); as title) {
      <h2 class="place" [title]="title">{{ title }}</h2>
    } @else {
      <phx-brand-logo class="place" href="/" [alt]="brand().name" (click)="openHome.emit($event)">
        <keel-brand phxLogoFull size="menu" [brand]="brand()" />
        <span phxLogoMark class="mark" aria-hidden="true">
          @if (image(); as image) {
            <span class="glyph" [style.--keel-brand-mark]="image"></span>
          } @else {
            {{ brand().initial }}
          }
        </span>
      </phx-brand-logo>
    }
    <phx-sidebar-search
      [compact]="true"
      [(query)]="query"
      [(expanded)]="expanded"
      (keydown)="fromField($event)"
    />
    @if (state.mobile()) {
      <button
        phxIconButton
        class="close"
        type="button"
        icon="x"
        [label]="labels.close"
        [title]="labels.close"
        (click)="state.closeSidebar()"
      ></button>
    }
  `,
  styles: `
    :host {
      display: flex;
      gap: 4px;
      align-items: center;
      width: 100%;
      min-width: 0;
      height: 32px;
      --phx-control-height: 32px;
    }
    .place {
      flex: 1;
      min-width: 0;
    }
    h2 {
      margin: 0;
      overflow: hidden;
      font: 600 16px / 22px var(--phx-font-sans);
      color: var(--phx-ink);
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    :host(.mobile) h2 {
      font-size: 17px;
    }
    :host(.searching) .place {
      display: none;
    }
    phx-brand-logo {
      grid-template-columns: minmax(0, 1fr);
      --phx-brand-logo-max-width: 100%;
    }
    phx-brand-logo ::ng-deep .link,
    phx-brand-logo ::ng-deep .variant {
      grid-template-columns: minmax(0, 1fr);
      min-width: 0;
      max-width: 100%;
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
    .glyph {
      width: 16px;
      height: 16px;
      background: var(--phx-ink-on-status);
      mask-image: var(--keel-brand-mark);
      mask-repeat: no-repeat;
      mask-position: center;
      mask-size: contain;
    }
    phx-sidebar-search.expanded {
      --phx-control-height-compact: 22px;
      flex: 1 1 0;
      width: auto;
      min-width: 0;
      height: 30px;
    }
    :host-context(phx-sidebar.compact) {
      justify-content: center;
    }
    :host-context(phx-sidebar.compact) .place {
      flex: none;
      width: var(--phx-control-height);
      overflow: hidden;
    }
    :host-context(phx-sidebar.compact) phx-sidebar-search {
      display: none;
    }
  `,
  host: {
    '[class.mobile]': 'state.mobile()',
    '[class.searching]': 'expanded()',
  },
})
export class KeelMenuHeadComponent {
  protected readonly state = inject(PhxLayoutState);
  protected readonly labels = inject(PHX_LABELS);

  readonly name = input.required<string | null>();
  readonly brand = input.required<BrandView>();
  readonly query = model('');
  readonly openHome = output<MouseEvent>();
  readonly enter = output<void>();
  readonly down = output<void>();

  protected readonly expanded = signal(false);
  protected readonly image = computed(() => {
    const mark = this.brand().mark;
    return mark === null ? null : markImage(mark);
  });

  constructor() {
    const host = inject<ElementRef<HTMLElement>>(ElementRef).nativeElement;
    effect(() => {
      const empty = this.query() === '';
      untracked(() => {
        const field = host.querySelector('phx-sidebar-search input');
        if (!empty) {
          this.expanded.set(true);
        } else if (field !== host.ownerDocument.activeElement) {
          this.expanded.set(false);
        }
      });
    });
  }

  protected fromField(event: KeyboardEvent): void {
    if (!(event.target instanceof HTMLInputElement) || event.isComposing) {
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      this.enter.emit();
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      this.down.emit();
    }
  }
}
