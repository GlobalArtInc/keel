import {
  ChangeDetectorRef,
  Component,
  ElementRef,
  Injector,
  afterNextRender,
  afterRender,
  afterRenderEffect,
  computed,
  inject,
  linkedSignal,
  signal,
  viewChild,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router, RouterOutlet } from '@angular/router';
import { KeelBoot, KeelI18n, KeelProblems } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { BootBrand } from '@globalart/keel/meta';
import { KeelAsideCover, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxBrandLogoComponent,
  PhxIconButtonComponent,
  PhxLayoutComponent,
  PhxLayoutState,
  PhxSidebarComponent,
  PhxSidebarGroupComponent,
  PhxSidebarItemComponent,
  PhxTabBarComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  PhxTabsService,
  PhxTextButtonComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { filter, map } from 'rxjs';
import { KeelRailComponent } from '../rail/rail.component';
import { KeelSu } from '../rail/su';
import { KeelWorkspace } from '../workspace/workspace';
import { KeelBrandComponent, markImage } from './brand.component';
import { KeelProductChoices } from './product-choices';
import { KeelProductHeadComponent } from './product-head.component';
import { ownSectionOf, type ProductEntry } from './product-menu';
import { KeelProductMenu } from './product-menu.service';
import { KeelProductShownComponent } from './product-shown.component';
import {
  brandOf,
  leavesOf,
  problemKeysOf,
  screenFunc,
  sectionEntryOf,
  sidebarOf,
  type MenuEntry,
} from './sidebar';

export const MENU_KEY = 'menu.system';
export const ACTING_AS_KEY = 'keel.shell.acting_as.banner';
export const ACTING_EXIT_KEY = 'keel.shell.acting_as.exit';
export const SIDEBAR_STORAGE_KEY = 'keel-sidebar-collapsed';
export const TABS_LABEL_KEY = 'keel.shell.workspace.tabs';
export const REFRESH_LABEL_KEY = 'keel.shell.workspace.refresh';
export const OPEN_NEW_LABEL_KEY = 'keel.shell.workspace.open_new';

const NO_BRAND: BootBrand = { name: '', hue: 0, chroma: 0 };
const NARROW_CHOICE = 'phx-sidebar keel-product-narrow .narrow';
const ACTIVE_TAB = 'phx-tab-bar [role="tab"][aria-selected="true"]';

function keepInPlace(element: HTMLElement, top: number): void {
  const moved = element.getBoundingClientRect().top - top;
  const scroller = element.closest('.menu');
  if (moved !== 0 && scroller !== null) {
    scroller.scrollTop += moved;
  }
}

export function plainClick(event: MouseEvent): boolean {
  return (
    !event.defaultPrevented &&
    event.button === 0 &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.shiftKey &&
    !event.altKey
  );
}

@Component({
  selector: 'keel-layout',
  imports: [
    RouterOutlet,
    PhxLayoutComponent,
    PhxSidebarComponent,
    PhxSidebarGroupComponent,
    PhxSidebarItemComponent,
    PhxBrandLogoComponent,
    PhxBannerComponent,
    PhxIconButtonComponent,
    PhxTabBarComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
    PhxTextButtonComponent,
    KeelRailComponent,
    KeelBrandComponent,
    KeelProductHeadComponent,
    KeelProductShownComponent,
  ],
  providers: [KeelProductChoices, KeelProductMenu],
  template: `
    <phx-layout [storageKey]="storageKey" [class.covered]="covered()">
      <phx-sidebar
        phxSidebar
        density="compact"
        [attr.inert]="outOfReach()"
        [label]="menuLabel()"
        [(query)]="query"
      >
        <phx-brand-logo [alt]="brand().name">
          <keel-brand phxLogoFull size="menu" [brand]="brand()" />
          <span phxLogoMark class="mark" aria-hidden="true">
            @if (brand().mark; as mark) {
              <span class="glyph" [style.--keel-brand-mark]="markImage(mark)"></span>
            } @else {
              {{ brand().initial }}
            }
          </span>
        </phx-brand-logo>
        @if (product.view(); as view) {
          <keel-product-head
            [attr.data-product-menu]="view.path"
            [name]="view.name"
            [icon]="view.icon"
            [switcher]="view.switcher"
            (back)="showSections($event)"
            (listed)="product.reload()"
            (choose)="product.choose($event)"
            (follow)="product.follow($event)"
            (narrowTo)="product.narrowTo($event)"
          />
          @for (block of view.blocks; track $index) {
            <phx-sidebar-group
              class="group"
              [divided]="!$first"
              [ariaLabel]="view.name"
              [attr.data-group]="view.path"
            >
              @for (entry of block; track entry.path) {
                @if (entry.tabs.length > 0) {
                  <phx-sidebar-item
                    class="branch"
                    [attr.data-branch]="entry.path"
                    [label]="entry.label"
                    [icon]="entry.icon"
                    [badge]="badgeOf(entry)"
                    [active]="
                      (railed() || !product.isOpen(entry)) && holds(entry, view.highlighted)
                    "
                    [expanded]="product.isOpen(entry)"
                    (expandedChange)="toggleBranch(entry, $event)"
                  >
                    @for (child of entry.tabs; track child.path) {
                      <phx-sidebar-item
                        class="kid"
                        [label]="child.label"
                        [icon]="null"
                        [href]="child.url"
                        [disabled]="child.disabled"
                        [badge]="badgeOf(child)"
                        [active]="view.highlighted === child.func"
                        actionIcon="external-link"
                        [actionLabel]="openNewLabel()"
                        [attr.data-func]="child.func"
                        (click)="open($event, child)"
                        (action)="openInNewTab(child)"
                      />
                    }
                  </phx-sidebar-item>
                } @else {
                  <phx-sidebar-item
                    [label]="entry.label"
                    [icon]="entry.icon"
                    [href]="entry.url"
                    [disabled]="entry.disabled"
                    [badge]="badgeOf(entry)"
                    [active]="view.highlighted === entry.func"
                    actionIcon="external-link"
                    [actionLabel]="openNewLabel()"
                    [attr.data-func]="entry.func"
                    (click)="open($event, entry)"
                    (action)="openInNewTab(entry)"
                  />
                }
              }
            </phx-sidebar-group>
          }
        } @else {
          @for (group of groups(); track group.id) {
            <phx-sidebar-group class="group" [ariaLabel]="group.label" [attr.data-group]="group.id">
              @for (entry of group.items; track entry.func) {
                <phx-sidebar-item
                  [label]="entry.label"
                  [icon]="entry.icon"
                  [href]="entry.url"
                  [badge]="badgeOf(entry)"
                  [active]="isActive(entry)"
                  actionIcon="external-link"
                  [actionLabel]="openNewLabel()"
                  [attr.data-func]="entry.func"
                  (click)="openSection($event, entry)"
                  (action)="openSectionInNewTab(entry)"
                />
              }
            </phx-sidebar-group>
          }
        }
      </phx-sidebar>
      <keel-rail phxRail [attr.inert]="outOfReach()" />
      @if (actor()) {
        <phx-banner
          phxLayoutBanner
          class="acting"
          status="warning"
          role="status"
          data-acting-as
          [attr.inert]="outOfReach()"
        >
          {{ actingText() }}
          <button
            phxBannerActions
            phxTextButton="link"
            type="button"
            class="exit"
            [disabled]="leaving()"
            (click)="exit()"
          >
            {{ exitLabel() }}
          </button>
        </phx-banner>
      }
      <phx-tab-bar
        phxTabBar
        [attr.inert]="outOfReach()"
        [tabs]="tabs.tabs()"
        [activeId]="tabs.activeId()"
        [label]="tabsLabel()"
        (activate)="workspace.activate($event)"
        (close)="workspace.close($event)"
        (closeOthers)="workspace.closeOthers($event)"
        (closeAll)="workspace.closeAll()"
      >
        <button
          phxTabBarEnd
          phxIconButton
          type="button"
          icon="rotate-cw"
          [label]="refreshLabel()"
          [title]="refreshLabel()"
          (click)="workspace.refresh()"
        ></button>
      </phx-tab-bar>
      @if (section(); as entry) {
        <phx-tab-group
          #strip
          class="section-tabs"
          [attr.inert]="outOfReach()"
          [label]="entry.label"
          [selectedIndex]="selectedTab()"
          (change)="openTab($event.index, strip)"
        >
          @for (tab of entry.tabs; track tab.func) {
            <phx-tab
              [label]="tab.label"
              [icon]="tab.icon"
              [badge]="problems.badge(tab.problem)"
              [attr.data-func]="tab.func"
            />
          }
        </phx-tab-group>
      }
      <keel-product-shown
        [attr.inert]="outOfReach()"
        [value]="product.shownOnly()"
        (showAll)="showAll()"
      />
      <router-outlet />
    </phx-layout>
  `,
  styles: `
    :host {
      display: block;
      height: 100vh;
    }
    @supports (height: 100dvh) {
      :host {
        height: 100dvh;
      }
    }
    phx-layout {
      --phx-sidebar-width: 264px;
      --phx-sidebar-width-collapsed: 56px;
      --phx-rail-width: 56px;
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
    phx-sidebar.dense ::ng-deep .panel > .header {
      display: flex;
      gap: 8px;
      align-items: center;
      height: 56px;
      padding: 12px;
      --phx-control-height: 32px;
    }
    phx-sidebar.dense ::ng-deep .panel > .header .logo {
      flex: 1 1 0;
      width: auto;
      min-width: 0;
      margin: 0;
      padding-left: 10px;
    }
    phx-sidebar.dense ::ng-deep .panel > .header phx-brand-logo {
      grid-template-columns: minmax(0, 1fr);
      width: 100%;
      min-width: 0;
      --phx-brand-logo-max-width: 100%;
    }
    phx-sidebar.dense ::ng-deep .panel > .header .variant {
      grid-template-columns: minmax(0, 1fr);
      min-width: 0;
      max-width: 100%;
    }
    phx-sidebar.dense ::ng-deep .panel > .header .actions {
      flex: none;
      gap: 4px;
      padding: 0;
    }
    phx-sidebar.dense ::ng-deep .panel > .header:has(phx-sidebar-search.expanded) .logo {
      display: none;
    }
    phx-sidebar.dense ::ng-deep .panel > .header:has(phx-sidebar-search.expanded) .actions {
      flex: 1 1 0;
      min-width: 0;
    }
    phx-sidebar.dense ::ng-deep .panel > .header:has(phx-sidebar-search.expanded) .pin {
      display: none;
    }
    phx-sidebar.dense ::ng-deep .panel > .header phx-sidebar-search.expanded {
      --phx-control-height-compact: 22px;
      flex: 1 1 0;
      width: auto;
      min-width: 0;
    }
    phx-sidebar.dense.compact ::ng-deep .panel > .header {
      flex-direction: column;
      gap: 8px;
      height: auto;
      padding: 12px 0;
    }
    phx-sidebar.dense.compact ::ng-deep .panel > .header .logo {
      flex: none;
      width: var(--phx-control-height);
      padding-left: 0;
      overflow: hidden;
    }
    phx-sidebar.dense.compact ::ng-deep .panel > .header .actions {
      flex-direction: column;
    }
    phx-sidebar.dense.compact ::ng-deep .panel > .header phx-sidebar-search {
      display: none;
    }
    phx-layout.mobile ::ng-deep .phx-layout__content > .page {
      padding-top: 16px;
    }
    phx-layout.covered ::ng-deep .phx-layout__content {
      z-index: calc(var(--phx-z-sidebar) + 1);
    }
    phx-layout.mobile ::ng-deep keel-aside .wide > .panel {
      width: 100%;
      border: 0;
    }
    .acting {
      margin: 0;
    }
    phx-sidebar-item.branch ::ng-deep .children {
      padding-left: 6px;
      margin: 0 0 4px 17px;
      border-left: 1px solid var(--phx-line);
    }
    phx-sidebar phx-sidebar-item.branch phx-sidebar-item.kid ::ng-deep .item {
      padding-left: 9px;
    }
    phx-sidebar.compact phx-sidebar-item.branch ::ng-deep .children {
      display: none;
    }
    .section-tabs {
      min-width: 0;
      max-width: 100%;
      padding-bottom: var(--phx-radius-large);
      margin-bottom: calc(-1 * var(--phx-radius-large));
      overflow: hidden;
      background-color: var(--phx-surface);
      border-radius: var(--phx-radius-large) var(--phx-radius-large) 0 0;
    }
    .section-tabs ::ng-deep .header {
      overflow-x: auto;
      scrollbar-width: none;
    }
    .section-tabs ::ng-deep .header::-webkit-scrollbar {
      display: none;
    }
    .section-tabs ::ng-deep .header::after {
      display: none;
    }
    .section-tabs ::ng-deep .tab {
      flex: 1 0 0%;
      min-width: max-content;
    }
    .section-tabs ::ng-deep .tab_active {
      box-shadow: inset 0 -2px 0 var(--phx-accent);
    }
  `,
})
export class KeelLayoutComponent {
  protected readonly problems = inject(KeelProblems);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly su = inject(KeelSu);
  private readonly toasts = inject(PhxToastService);
  private readonly busy = signal(false);
  protected readonly covered = inject(KeelAsideCover).covered;
  protected readonly outOfReach = computed(() => (this.covered() ? '' : null));

  protected readonly workspace = inject(KeelWorkspace);
  protected readonly product = inject(KeelProductMenu);
  protected readonly tabs = inject(PhxTabsService);
  private readonly layoutState = inject(PhxLayoutState);
  private readonly sidebar = viewChild(PhxSidebarComponent);
  protected readonly railed = computed(() => this.sidebar()?.compact() ?? false);
  private readonly shownMenu = computed(() => this.product.view()?.path ?? null);
  protected readonly query = linkedSignal({ source: this.shownMenu, computation: () => '' });
  protected readonly storageKey = SIDEBAR_STORAGE_KEY;
  protected readonly markImage = markImage;
  readonly leaving = this.busy.asReadonly();
  readonly groups = computed(() => {
    const payload = this.boot.payload();
    return payload === null ? [] : sidebarOf(payload, (key) => this.i18n.t(key));
  });
  readonly brand = computed(() =>
    brandOf(this.boot.brand() ?? NO_BRAND, (key) => this.i18n.t(key)),
  );
  readonly actor = computed(() => this.boot.principal()?.actor ?? null);
  private readonly url = toSignal(
    this.router.events.pipe(
      filter((event): event is NavigationEnd => event instanceof NavigationEnd),
      map((event) => event.urlAfterRedirects),
    ),
    { initialValue: this.router.url },
  );
  protected readonly func = computed(() => screenFunc(this.router.parseUrl(this.url())));
  protected readonly section = computed(() => {
    const func = this.func();
    if (func !== null && ownSectionOf(this.boot.menu(), func) !== null) {
      return null;
    }
    const entry = sectionEntryOf(this.groups(), func);
    return entry !== null && entry.tabs.length > 1 ? entry : null;
  });
  protected readonly selectedTab = computed(() => {
    const func = this.func();
    return this.section()?.tabs.findIndex((tab) => tab.func === func) ?? -1;
  });

  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly changes = inject(ChangeDetectorRef);

  constructor() {
    afterRenderEffect(() => {
      this.section();
      this.selectedTab();
      this.revealSelectedTab();
    });
    afterRender(() => {
      const covered = this.covered();
      this.host.nativeElement.querySelector('phx-topbar')?.toggleAttribute('inert', covered);
    });
  }

  protected readonly menuLabel = computed(() => this.i18n.t(MENU_KEY));
  protected readonly actingText = computed(() =>
    this.i18n.t(ACTING_AS_KEY, { login: this.boot.principal()?.login ?? '' }),
  );
  protected readonly exitLabel = computed(() => this.i18n.t(ACTING_EXIT_KEY));
  protected readonly tabsLabel = computed(() => this.i18n.t(TABS_LABEL_KEY));
  protected readonly refreshLabel = computed(() => this.i18n.t(REFRESH_LABEL_KEY));
  protected readonly openNewLabel = computed(() => this.i18n.t(OPEN_NEW_LABEL_KEY));

  private revealSelectedTab(): void {
    const strip = this.host.nativeElement.querySelector<HTMLElement>(
      'phx-tab-group.section-tabs [role="tablist"]',
    );
    const tab = strip?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
    if (strip === null || strip === undefined || tab === null || tab === undefined) {
      return;
    }
    strip.scrollLeft = tab.offsetLeft - (strip.clientWidth - tab.offsetWidth) / 2;
  }

  badgeOf(entry: MenuEntry): number | null {
    const counts = problemKeysOf(entry).map((key) => this.problems.badge(key) ?? 0);
    const total = counts.reduce((sum, count) => sum + count, 0);
    return total === 0 ? null : total;
  }

  isActive(entry: MenuEntry): boolean {
    return [entry, ...leavesOf(entry)].some((item) =>
      this.router.isActive(item.url, {
        paths: 'exact',
        queryParams: 'ignored',
        fragment: 'ignored',
        matrixParams: 'ignored',
      }),
    );
  }

  open(event: MouseEvent, entry: MenuEntry): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    this.product.showProduct();
    void this.workspace.openFunc(entry);
  }

  openInNewTab(entry: MenuEntry): void {
    this.product.showProduct();
    void this.workspace.openInNewTab(entry);
  }

  protected toggleBranch(entry: ProductEntry, open: boolean): void {
    const branches = this.host.nativeElement.querySelectorAll<HTMLElement>('[data-branch]');
    const header = [...branches]
      .find((branch) => branch.dataset['branch'] === entry.path)
      ?.querySelector<HTMLElement>('button.item');
    const top = header?.getBoundingClientRect().top ?? 0;
    this.product.setOpen(entry, open);
    if (header) {
      this.changes.detectChanges();
      keepInPlace(header, top);
    }
  }

  protected showAll(): void {
    const root = this.host.nativeElement;
    const tucked = this.layoutState.mobile() || this.layoutState.sidebarCollapsed();
    const choice = tucked ? null : root.querySelector<HTMLElement>(NARROW_CHOICE);
    const rest = choice ?? root.querySelector<HTMLElement>(ACTIVE_TAB);
    rest?.focus({ preventScroll: true });
    this.product.narrowTo('');
  }

  holds(branch: ProductEntry, highlighted: string | null): boolean {
    return leavesOf(branch).some((entry) => entry.func === highlighted);
  }

  showSections(fromKeyboard: boolean): void {
    const path = this.product.view()?.path;
    this.product.showGeneral();
    if (fromKeyboard && path !== undefined) {
      this.focusSection(path);
    }
  }

  openSection(event: MouseEvent, entry: MenuEntry): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    if (this.layoutState.mobile() && ownSectionOf(this.boot.menu(), entry.func) !== null) {
      this.layoutState.openSidebar();
    }
    const opened = this.product.openSection(entry, false);
    if (event.detail === 0) {
      void opened.then(() => this.focusProduct(entry));
    }
  }

  openSectionInNewTab(entry: MenuEntry): void {
    void this.product.openSection(entry, true);
  }

  async openTab(index: number, strip: PhxTabGroupComponent): Promise<void> {
    const tab = this.section()?.tabs[index];
    if (tab === undefined) {
      return;
    }
    const opened = await this.workspace.openFromMenu(this.workspace.address(tab.url), true);
    if (!opened) {
      strip.selectedIndex.set(this.selectedTab());
    }
  }

  private focusSection(path: string): void {
    const menu = this.boot.menu();
    const entry = this.groups()
      .flatMap((group) => group.items)
      .find((item) => ownSectionOf(menu, item.func)?.path === path);
    if (entry === undefined) {
      return;
    }
    afterNextRender(() => this.itemElement(entry.func)?.focus(), { injector: this.injector });
  }

  private focusProduct(entry: MenuEntry): void {
    const path = ownSectionOf(this.boot.menu(), entry.func)?.path;
    if (path === undefined) {
      return;
    }
    afterNextRender(
      () => {
        const view = this.product.view();
        if (view?.path !== path) {
          return;
        }
        const highlighted = view.highlighted === null ? null : this.itemElement(view.highlighted);
        highlighted?.focus();
        if (highlighted === null || document.activeElement !== highlighted) {
          this.host.nativeElement.querySelector<HTMLElement>('keel-product-head .back')?.focus();
        }
      },
      { injector: this.injector },
    );
  }

  private itemElement(func: string): HTMLElement | null {
    return this.host.nativeElement.querySelector<HTMLElement>(
      `phx-sidebar-item[data-func="${func}"] .item`,
    );
  }

  async exit(): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    try {
      const envelope = await this.su.exit();
      if (!envelope.ok) {
        this.toasts.danger(describeError(this.i18n, envelope.error));
      }
    } catch (error: unknown) {
      this.toasts.danger(describeError(this.i18n, unreachable(error)));
    } finally {
      this.busy.set(false);
    }
  }
}
