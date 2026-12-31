import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectorRef,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  afterEveryRender,
  computed,
  effect,
  inject,
  linkedSignal,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router, RouterOutlet } from '@angular/router';
import { KeelBoot, KeelI18n, KeelProblems, PROBLEM_LIST } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { BootBrand } from '@globalart/keel/meta';
import { KeelAsideCover, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxIconButtonComponent,
  PhxLayoutComponent,
  PhxSidebarComponent,
  PhxSidebarGroupComponent,
  PhxSidebarItemComponent,
  PhxSkeletonComponent,
  PhxTabBarComponent,
  PhxTabsService,
  type PhxTabArea,
  PhxTextButtonComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { filter, map } from 'rxjs';
import { KeelFindComponent } from '../find/find.component';
import { HOME_URL } from '../guard';
import { KeelRailComponent } from '../rail/rail.component';
import { KeelSu } from '../rail/su';
import { KeelTabAreas } from '../workspace/tab-areas';
import { KeelChoiceNames } from '../workspace/tab-details';
import { KeelWorkspace } from '../workspace/workspace';
import type { AreaLink, MenuHit } from './area-view';
import { areaOfFunc } from './areas';
import { KeelAreasComponent, type AreaClick } from './areas.component';
import { KeelMenuHeadComponent } from './menu-head.component';
import { KeelMenuHitsComponent, type HitClick } from './menu-hits.component';
import { KeelProductChoices } from './product-choices';
import { KeelProductHeadComponent } from './product-head.component';
import type { ProductEntry } from './product-menu';
import { KeelProductMenu } from './product-menu.service';
import { KeelProductShownComponent } from './product-shown.component';
import { brandOf, leavesOf, problemKeysOf, type MenuEntry } from './sidebar';

export const ACTING_AS_KEY = 'keel.shell.acting_as.banner';
export const ACTING_EXIT_KEY = 'keel.shell.acting_as.exit';
export const SIDEBAR_STORAGE_KEY = 'keel-sidebar-collapsed';
export const TABS_LABEL_KEY = 'keel.shell.workspace.tabs';
export const REFRESH_LABEL_KEY = 'keel.shell.workspace.refresh';
export const FIND_ALL_KEY = 'keel.shell.tabs.find_all';
export const CLOSE_ALL_IN_KEY = 'keel.shell.tabs.close_all_in';
export const OPEN_NEW_LABEL_KEY = 'keel.shell.workspace.open_new';
export const AREA_REST_MS = 120;

const NO_BRAND: BootBrand = { name: '', hue: 0, chroma: 0 };
const NARROW_CHOICE = 'phx-sidebar keel-product-narrow .narrow';
const ACTIVE_TAB = 'phx-tab-bar [role="tab"][aria-selected="true"]';
const FIRST_HIT = 'keel-menu-hits a.hit';
const OVERLAY = '.cdk-overlay-container';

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
    PhxSkeletonComponent,
    PhxBannerComponent,
    PhxIconButtonComponent,
    PhxTabBarComponent,
    PhxTextButtonComponent,
    KeelRailComponent,
    KeelAreasComponent,
    KeelMenuHeadComponent,
    KeelMenuHitsComponent,
    KeelProductHeadComponent,
    KeelProductShownComponent,
    KeelFindComponent,
  ],
  providers: [KeelProductChoices, KeelProductMenu],
  template: `
    <phx-layout
      [collapsed]="folded()"
      (collapsedChange)="keepPin($event)"
      [class.covered]="raised()"
      [class.striped]="striped()"
    >
      <div
        #side
        phxSidebar
        class="side"
        [class.striped]="striped()"
        [attr.inert]="outOfReach()"
        (mouseenter)="peek()"
        (mouseleave)="unpeek($event)"
      >
        @if (striped()) {
          <keel-areas
            [areas]="areas()"
            [brand]="brand()"
            [home]="home()"
            (openArea)="openArea($event)"
            (openHome)="goHome($event)"
            (reachArea)="reachArea($event)"
            (leaveAreas)="dropAim()"
          />
        }
        <phx-sidebar
          density="compact"
          [searchable]="false"
          [pinnable]="!atHome()"
          [label]="menuName()"
          [attr.data-menu]="shownId()"
        >
          <keel-menu-head
            phxSidebarLogo
            [name]="striped() ? menuName() : null"
            [brand]="brand()"
            [(query)]="query"
            (openHome)="goHome($event)"
            (enter)="openFirstHit()"
            (down)="focusFirstHit()"
          />
          @let view = product.view();
          @if (searching()) {
            <keel-menu-hits [hits]="hits()" (openHit)="openHit($event)" />
          } @else if (view) {
            @if (view.switcher; as switcher) {
              <keel-product-head
                [switcher]="switcher"
                (listed)="product.reload()"
                (choose)="product.choose($event)"
                (follow)="product.follow($event)"
                (narrowTo)="product.narrowTo($event)"
              />
            }
            @for (block of view.blocks; track $index) {
              <phx-sidebar-group
                class="group"
                [divided]="!$first"
                [ariaLabel]="view.name"
                [attr.data-group]="view.id"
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
                        @if (child.tabs.length > 0) {
                          <phx-sidebar-item
                            class="kid grown"
                            [attr.data-branch]="child.path"
                            [label]="child.label"
                            [icon]="null"
                            [active]="!product.isGroupOpen(child) && holds(child, view.highlighted)"
                            [expanded]="product.isGroupOpen(child)"
                            (expandedChange)="toggleGroup(child, $event)"
                            (mouseenter)="hintCut($event, child.label)"
                          >
                            @for (kind of child.tabs; track kind.path) {
                              <phx-sidebar-item
                                class="kid"
                                [label]="kind.label"
                                [icon]="null"
                                [href]="kind.url"
                                [active]="view.highlighted === kind.key"
                                actionIcon="external-link"
                                [actionLabel]="openNewLabel()"
                                [attr.data-func]="kind.func"
                                [attr.data-key]="kind.key"
                                (mouseenter)="hintCut($event, kind.label)"
                                (click)="open($event, kind)"
                                (action)="openInNewTab(kind)"
                              />
                            }
                          </phx-sidebar-item>
                        } @else {
                          <phx-sidebar-item
                            class="kid"
                            [label]="child.label"
                            [icon]="null"
                            [href]="child.url"
                            [disabled]="child.disabled"
                            [badge]="badgeOf(child)"
                            [active]="view.highlighted === child.key"
                            actionIcon="external-link"
                            [actionLabel]="openNewLabel()"
                            [attr.data-func]="child.func"
                            [attr.data-key]="child.key"
                            (mouseenter)="hintCut($event, child.label)"
                            (click)="open($event, child)"
                            (action)="openInNewTab(child)"
                          />
                        }
                      }
                      @if (entry.growing) {
                        <div class="growing">
                          <phx-skeleton height="12px" width="70%" />
                        </div>
                      }
                    </phx-sidebar-item>
                  } @else {
                    <phx-sidebar-item
                      [label]="entry.label"
                      [icon]="entry.icon"
                      [href]="entry.url"
                      [disabled]="entry.disabled"
                      [badge]="badgeOf(entry)"
                      [active]="view.highlighted === entry.key"
                      actionIcon="external-link"
                      [actionLabel]="openNewLabel()"
                      [attr.data-func]="entry.func"
                      [attr.data-key]="entry.key"
                      (click)="open($event, entry)"
                      (action)="openInNewTab(entry)"
                    />
                  }
                }
              </phx-sidebar-group>
            }
          }
        </phx-sidebar>
      </div>
      <keel-rail phxRail [attr.inert]="outOfReach()" (find)="finding.set(true)" />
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
        [tabs]="workspace.strip()"
        [activeId]="tabs.activeId()"
        [label]="tabsLabel()"
        [areaLabel]="areaLabel()"
        [otherAreas]="otherAreas()"
        [closedTabs]="workspace.closedTabs()"
        [findLabel]="findLabel()"
        [closeAllLabel]="closeAllLabel()"
        arrangeable
        (activate)="workspace.activate($event)"
        (close)="workspace.close($event)"
        (closeOthers)="workspace.closeOthers($event)"
        (closeRight)="workspace.closeRight($event)"
        (closeAll)="workspace.closeAll()"
        (move)="workspace.move($event)"
        (pin)="workspace.pin($event)"
        (reopen)="workspace.restore($event.id)"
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
      <keel-product-shown
        [attr.inert]="outOfReach()"
        [value]="product.shownOnly()"
        (showAll)="showAll()"
      />
      <router-outlet />
    </phx-layout>
    <keel-find [(open)]="finding" (chosen)="closeOnPhone()" />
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
    phx-layout.striped {
      --phx-sidebar-width: 300px;
      --phx-sidebar-width-collapsed: 100px;
    }
    .side {
      height: 100%;
      min-height: 0;
    }
    .side.striped {
      display: grid;
      grid-template-rows: minmax(0, 1fr);
      grid-template-columns: 100px auto;
    }
    .side.striped phx-sidebar {
      --phx-sidebar-width: 200px;
      --phx-sidebar-width-collapsed: 0px;
    }
    phx-layout.mobile .side.striped {
      grid-template-columns: 100px auto;
    }
    phx-layout.mobile .side.striped phx-sidebar {
      --phx-sidebar-width: 222px;
    }
    phx-layout.mobile .side.striped keel-areas:not(.open) {
      transform: translateX(-322px);
    }
    phx-layout.mobile .side.striped phx-sidebar:not(.open) ::ng-deep .panel {
      transform: translateX(calc(-100% - 100px));
    }
    phx-sidebar.dense ::ng-deep .panel > .header {
      display: flex;
      gap: 4px;
      align-items: center;
      height: 56px;
      padding: 12px 9px 12px 5px;
      --phx-control-height: 32px;
    }
    phx-sidebar.dense ::ng-deep .panel > .header .logo {
      flex: 1 1 0;
      grid-template-columns: minmax(0, 1fr);
      width: auto;
      min-width: 0;
      padding-left: 9px;
      margin: 0;
    }
    phx-sidebar.dense ::ng-deep .panel > .header .actions {
      flex: none;
      gap: 4px;
      padding: 0;
    }
    phx-sidebar.dense ::ng-deep .panel > .header:has(phx-sidebar-search.expanded) .logo {
      padding-left: 0;
    }
    phx-sidebar.dense ::ng-deep .panel > .header:has(phx-sidebar-search.expanded) .actions {
      display: none;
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
    phx-sidebar.dense:not(.compact) ::ng-deep .panel > .menu {
      padding: 0 9px 24px 5px;
    }
    phx-layout.mobile phx-sidebar.dense ::ng-deep .panel > .header {
      height: 60px;
      padding: 16px 12px 12px 10px;
    }
    phx-layout.mobile phx-sidebar.dense ::ng-deep .panel > .menu {
      padding: 0 12px 24px 10px;
    }
    phx-sidebar:not(.compact) phx-sidebar-item ::ng-deep .item {
      height: 27px;
    }
    phx-sidebar:not(.compact) phx-sidebar-item.kid ::ng-deep .item {
      height: 26px;
    }
    phx-layout.mobile phx-sidebar:not(.compact) phx-sidebar-item ::ng-deep .item {
      height: 38px;
    }
    phx-sidebar phx-sidebar-item ::ng-deep .badge {
      box-sizing: border-box;
      justify-content: center;
      min-width: 16px;
      padding: 0 4px;
      font: 600 12px / 16px var(--phx-font-sans);
      color: var(--phx-ink);
      background-color: var(--phx-warning-soft-strong);
      border-radius: var(--phx-radius-full);
    }
    phx-sidebar phx-sidebar-item ::ng-deep .icon-wrapper,
    phx-sidebar phx-sidebar-item ::ng-deep .icon-wrapper svg {
      width: 18px;
      height: 18px;
    }
    phx-layout.mobile {
      --phx-layout-content-padding-mobile: 16px 0 0;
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
      margin: 0 0 4px 18px;
      border-left: 1px solid var(--phx-line);
    }
    phx-sidebar phx-sidebar-item.branch phx-sidebar-item.kid ::ng-deep .item {
      padding-left: 9px;
    }
    phx-sidebar-item.branch phx-sidebar-item.grown ::ng-deep .children {
      padding-left: 4px;
      margin: 0 0 4px 10px;
    }
    phx-sidebar.compact phx-sidebar-item.branch ::ng-deep .children {
      display: none;
    }
    .growing {
      display: flex;
      align-items: center;
      height: 26px;
      padding: 0 9px;
    }
  `,
  host: {
    '(document:pointerdown)': 'dismissPeek($event)',
  },
})
export class KeelLayoutComponent {
  private readonly problems = inject(KeelProblems);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly su = inject(KeelSu);
  private readonly toasts = inject(PhxToastService);
  private readonly document = inject(DOCUMENT);
  private readonly busy = signal(false);
  private aim: ReturnType<typeof setTimeout> | undefined;
  private justOpened = false;
  private readonly tucked = signal(this.readPin());
  protected readonly covered = inject(KeelAsideCover).covered;
  protected readonly raised = inject(KeelAsideCover).raised;
  protected readonly outOfReach = computed(() => (this.covered() ? '' : null));
  protected readonly finding = signal(false);

  protected readonly workspace = inject(KeelWorkspace);
  protected readonly product = inject(KeelProductMenu);
  protected readonly tabs = inject(PhxTabsService);
  protected readonly tabAreas = inject(KeelTabAreas);
  private readonly side = viewChild<ElementRef<HTMLElement>>('side');
  private readonly sidebar = viewChild(PhxSidebarComponent);
  protected readonly railed = computed(() => this.sidebar()?.compact() ?? false);
  protected readonly shownId = computed(() => this.product.view()?.id ?? null);
  protected readonly query = linkedSignal({ source: this.shownId, computation: () => '' });
  protected readonly searching = computed(() => this.query().trim() !== '');
  protected readonly hits = computed(() => this.product.find(this.query()));
  readonly leaving = this.busy.asReadonly();
  readonly brand = computed(() =>
    brandOf(this.boot.brand() ?? NO_BRAND, (key) => this.i18n.t(key)),
  );
  readonly actor = computed(() => this.boot.principal()?.actor ?? null);
  protected readonly striped = computed(() => this.product.areas().length > 1);
  protected readonly menuName = computed(() => this.product.view()?.name ?? this.brand().name);
  private readonly openTotal = computed(() =>
    [...this.problems.open().values()].reduce((sum, count) => sum + count, 0),
  );
  private readonly problemArea = computed(
    () => areaOfFunc(this.product.areas(), PROBLEM_LIST)?.id ?? null,
  );
  protected readonly areas = computed((): AreaLink[] => {
    const total = this.openTotal();
    const holder = this.problemArea();
    return this.product
      .links()
      .map((link) => ({ ...link, badge: link.id === holder && total > 0 ? total : null }));
  });
  private readonly url = toSignal(
    this.router.events.pipe(
      filter((event): event is NavigationEnd => event instanceof NavigationEnd),
      map((event) => event.urlAfterRedirects),
    ),
    { initialValue: this.router.url },
  );
  protected readonly home = computed(() => this.url().split(/[?#]/)[0] === HOME_URL);
  protected readonly atHome = computed(() => this.striped() && this.home());
  protected readonly folded = computed(() => this.atHome() || this.tucked());

  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly changes = inject(ChangeDetectorRef);

  constructor() {
    inject(DestroyRef).onDestroy(() => this.dropAim());
    const choices = inject(KeelProductChoices);
    const names = inject(KeelChoiceNames);
    effect(() => {
      for (const func of this.workspace.wantedSwitchers()) {
        const list = choices.of(func);
        untracked(() => {
          if (list === null) {
            void choices.first(func);
          } else {
            names.learn(func, list.choices);
          }
        });
      }
    });
    effect(() => {
      if (this.searching()) {
        untracked(() => this.product.prepareSearch());
      }
    });
    effect(() => {
      if (this.atHome()) {
        untracked(() => this.settleAtHome());
      }
    });
    afterEveryRender(() => {
      const covered = this.covered();
      this.host.nativeElement.querySelector('phx-topbar')?.toggleAttribute('inert', covered);
    });
  }

  protected readonly actingText = computed(() =>
    this.i18n.t(ACTING_AS_KEY, { login: this.boot.principal()?.login ?? '' }),
  );
  protected readonly exitLabel = computed(() => this.i18n.t(ACTING_EXIT_KEY));
  protected readonly tabsLabel = computed(() => this.i18n.t(TABS_LABEL_KEY));
  protected readonly refreshLabel = computed(() => this.i18n.t(REFRESH_LABEL_KEY));
  protected readonly areaLabel = computed(() => {
    const shown = this.tabAreas.shown();
    const area = this.tabAreas.areas().find((item) => item.id === shown);
    return this.striped() && area !== undefined ? this.i18n.t(area.label) : null;
  });
  protected readonly otherAreas = computed((): PhxTabArea[] =>
    this.tabAreas.others().map(({ area, tabs }) => ({
      id: area.id,
      label: this.i18n.t(area.label),
      tabs: this.workspace.detailed(tabs),
    })),
  );
  protected readonly findLabel = computed(() =>
    this.striped() ? this.i18n.t(FIND_ALL_KEY) : null,
  );
  protected readonly closeAllLabel = computed(() => {
    const area = this.areaLabel();
    return area === null ? null : this.i18n.t(CLOSE_ALL_IN_KEY, { area });
  });
  protected readonly openNewLabel = computed(() => this.i18n.t(OPEN_NEW_LABEL_KEY));

  badgeOf(entry: MenuEntry): number | null {
    const listed = leavesOf(entry).some((leaf) => leaf.func === PROBLEM_LIST);
    const total = listed
      ? this.openTotal()
      : problemKeysOf(entry).reduce((sum, key) => sum + (this.problems.badge(key) ?? 0), 0);
    return total === 0 ? null : total;
  }

  open(event: MouseEvent, entry: MenuEntry): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    this.product.interrupt();
    void this.workspace.openFunc(entry);
  }

  openInNewTab(entry: MenuEntry): void {
    this.product.interrupt();
    void this.workspace.openInNewTab(entry);
  }

  protected openArea({ event, area }: AreaClick): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    this.dropAim();
    const phone = this.sidebar()?.state.mobile() ?? false;
    if (this.product.openArea(area.id, phone)) {
      this.closeOnPhone();
    } else {
      this.peek();
      this.justOpened = false;
    }
  }

  protected goHome(event: MouseEvent): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    this.closeOnPhone();
    void this.router.navigateByUrl(HOME_URL);
  }

  protected keepPin(collapsed: boolean): void {
    if (this.atHome()) {
      return;
    }
    this.tucked.set(collapsed);
    try {
      this.document.defaultView?.localStorage.setItem(SIDEBAR_STORAGE_KEY, String(collapsed));
    } catch {
      return;
    }
  }

  protected peek(): void {
    const state = this.sidebar()?.state;
    if (this.striped() && state?.sidebarCollapsed() && !state.sidebarOpen()) {
      state.openSidebar();
      this.justOpened = true;
    }
  }

  protected reachArea(id: string): void {
    this.peek();
    this.dropAim();
    const atOnce = this.justOpened;
    this.justOpened = false;
    if (atOnce) {
      this.showAimed(id);
    } else {
      this.aim = setTimeout(() => this.showAimed(id), AREA_REST_MS);
    }
  }

  protected dropAim(): void {
    clearTimeout(this.aim);
  }

  protected unpeek(event: MouseEvent): void {
    const next = event.relatedTarget;
    if (next instanceof Element && next.closest(OVERLAY) !== null) {
      return;
    }
    const state = this.sidebar()?.state;
    if (state?.sidebarCollapsed()) {
      state.closeSidebar();
    }
  }

  protected dismissPeek(event: Event): void {
    const state = this.sidebar()?.state;
    const side = this.side()?.nativeElement;
    const target = event.target;
    if (!state?.sidebarCollapsed() || !(target instanceof Element) || side === undefined) {
      return;
    }
    if (!side.contains(target) && target.closest(OVERLAY) === null) {
      state.closeSidebar();
    }
  }

  protected openHit({ event, hit }: HitClick): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    this.openFound(hit, event.detail === 0);
  }

  protected openFirstHit(): void {
    const [first] = this.hits();
    if (first !== undefined) {
      this.openFound(first, true);
    }
  }

  protected focusFirstHit(): void {
    this.host.nativeElement.querySelector<HTMLElement>(FIRST_HIT)?.focus();
  }

  protected toggleBranch(entry: ProductEntry, open: boolean): void {
    this.keepingInPlace(entry, () => this.product.setOpen(entry, open));
  }

  protected toggleGroup(group: ProductEntry, open: boolean): void {
    this.keepingInPlace(group, () => this.product.setGroupOpen(group, open));
  }

  protected hintCut(event: Event, label: string): void {
    const host = event.currentTarget;
    if (!(host instanceof Element)) {
      return;
    }
    const item = host.querySelector<HTMLElement>(':scope > .row > .item');
    const text = item?.querySelector<HTMLElement>('.label');
    if (!item || !text) {
      return;
    }
    if (text.scrollWidth > text.clientWidth) {
      item.title = label;
    } else {
      item.removeAttribute('title');
    }
  }

  private keepingInPlace(entry: ProductEntry, change: () => void): void {
    const branches = this.host.nativeElement.querySelectorAll<HTMLElement>('[data-branch]');
    const header = [...branches]
      .find((branch) => branch.dataset['branch'] === entry.path)
      ?.querySelector<HTMLElement>('button.item');
    const top = header?.getBoundingClientRect().top ?? 0;
    change();
    if (header) {
      this.changes.detectChanges();
      keepInPlace(header, top);
    }
  }

  protected showAll(): void {
    const root = this.host.nativeElement;
    const state = this.sidebar()?.state;
    const away = state !== undefined && (state.mobile() || state.sidebarCollapsed());
    const choice = away ? null : root.querySelector<HTMLElement>(NARROW_CHOICE);
    const rest = choice ?? root.querySelector<HTMLElement>(ACTIVE_TAB);
    rest?.focus({ preventScroll: true });
    this.product.showAll();
  }

  holds(branch: ProductEntry, highlighted: string | null): boolean {
    return leavesOf(branch).some((entry) => entry.key === highlighted);
  }

  private openFound(hit: MenuHit, fromKeyboard: boolean): void {
    this.releaseFocus();
    const opened = this.product.openHit(hit);
    this.query.set('');
    this.closeOnPhone();
    if (fromKeyboard) {
      void opened.then(() => this.focusHighlighted());
    }
  }

  private readPin(): boolean {
    try {
      return this.document.defaultView?.localStorage.getItem(SIDEBAR_STORAGE_KEY) === 'true';
    } catch {
      return false;
    }
  }

  private releaseFocus(): void {
    const active = document.activeElement;
    if (active instanceof HTMLElement && this.side()?.nativeElement.contains(active)) {
      active.blur();
    }
  }

  private settleAtHome(): void {
    const state = this.sidebar()?.state;
    if (state === undefined || state.mobile()) {
      return;
    }
    state.closeSidebar();
    const active = this.document.activeElement;
    if (
      active instanceof HTMLElement &&
      active.closest('phx-sidebar') !== null &&
      !active.matches(':focus-visible')
    ) {
      active.blur();
    }
  }

  private showAimed(id: string): void {
    const state = this.sidebar()?.state;
    if (this.atHome() && state !== undefined && !state.mobile() && state.sidebarOpen()) {
      this.product.showArea(id);
    }
  }

  protected closeOnPhone(): void {
    const state = this.sidebar()?.state;
    if (state?.mobile()) {
      state.closeSidebar();
    }
  }

  private focusHighlighted(): void {
    afterNextRender(
      () => {
        const key = this.product.view()?.highlighted ?? null;
        if (key !== null) {
          this.itemElement(key)?.focus();
        }
      },
      { injector: this.injector },
    );
  }

  private itemElement(key: string): HTMLElement | null {
    const rows = this.host.nativeElement.querySelectorAll<HTMLElement>(
      'phx-sidebar-item[data-key]',
    );
    const row = [...rows].find((candidate) => candidate.dataset['key'] === key);
    return row?.querySelector<HTMLElement>('.item') ?? null;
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
