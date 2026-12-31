import { DOCUMENT } from '@angular/common';
import { Injectable, computed, effect, inject, signal, untracked } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  NavigationCancel,
  NavigationCancellationCode,
  NavigationEnd,
  NavigationError,
  NavigationSkipped,
  NavigationStart,
  PRIMARY_OUTLET,
  Router,
  type Event as RouterEvent,
  type NavigationBehaviorOptions,
  type Params,
} from '@angular/router';
import { KeelBoot, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import { isIconName } from '@globalart/keel/forms';
import {
  AT_PARAM,
  RETURN_STATE,
  SCREEN_PATH,
  TAB_PARAM,
  titleKeyOf,
  type KeelScreenComponent,
  type KeelWorkspaceHost,
  type WorkspaceListState,
} from '@globalart/keel/renderer';
import {
  PhxConfirmService,
  PhxTabsService,
  phxTabDetails,
  type PhxClosedTab,
  type PhxConfirmRef,
  type PhxIconName,
  type PhxTab,
  type PhxTabMove,
  type PhxTabPin,
} from '@globalart/phoenix-ui';
import { Subject, filter, fromEvent, type Observable } from 'rxjs';
import { HOME_URL, hasDashboard } from '../guard';
import {
  growingItems,
  screenFunc,
  sectionEntry,
  sectionHome,
  sectionOf,
  type MenuEntry,
  type SectionEntry,
} from '../layout/sidebar';
import { anchored, blockOf, blocksOf, fromInBlock, nextInBlock, previousInBlock } from './blocks';
import { KeelKeptScreens } from './reuse';
import {
  KeelChoiceNames,
  switcherChoiceOf,
  traitsOf,
  type TraitSource,
  type TraitWords,
} from './tab-details';
import {
  HOME_TAB_ID,
  WORKSPACE_VERSION,
  emptyState,
  isClosedEntry,
  isTabData,
  isWorkspaceTab,
  parseState,
  renamedState,
  tabOfListKey,
  type WorkspaceClosedData,
  type WorkspaceState,
  type WorkspaceTab,
  type WorkspaceTabData,
} from './state';
import { KeelTabAreas, areaOfBlock, latestOf, neighbourOf } from './tab-areas';

const WORKSPACE_LIMIT = 20;
const HOME_TITLE_KEY = 'keel.shell.home.title';
const LOADING_KEY = 'keel.shell.loading';
const WORKSPACE_STORAGE_PREFIX = 'keel.workspace.v2.';
const HOME_ICON: PhxIconName = 'house';
const SELECTED_PARAM = 'selected';
const UNSAVED_TITLE_KEY = 'keel.shell.unsaved.title';
const UNSAVED_TEXT_KEY = 'keel.shell.unsaved.text';
const UNSAVED_TEXT_MANY_KEY = 'keel.shell.unsaved.text_many';
const UNSAVED_LEAVE_KEY = 'keel.shell.unsaved.leave';
const UNSAVED_STAY_KEY = 'keel.shell.unsaved.stay';
const CLOSED_PEER_PREFIX = 'closed:';
const DETAIL_SEPARATOR = ' \u00b7 ';

interface PendingTab {
  opener: string | null;
  label: string | null;
  after: string | null;
  tab: string | null;
  url: string | null;
  spent: string | null;
  restoring: string | null;
}

type MenuTarget = Pick<MenuEntry, 'func' | 'url'> & Partial<MenuEntry>;

interface Landing {
  tab: string | null;
  after?: string | null;
  spent?: string | null;
  replaceUrl?: boolean;
  returning?: boolean;
  restoring?: string;
}

interface Place {
  id: string;
  func: string | null;
}

interface ShownScreen {
  tab: string;
  url: string;
}

interface RouteQuestion {
  navigation: number;
  ref: PhxConfirmRef;
}

type AbandonedEvent = NavigationCancel | NavigationError | NavigationSkipped;

function readState(key: string): WorkspaceState {
  try {
    return parseState(localStorage.getItem(key));
  } catch {
    return emptyState();
  }
}

function attempt(action: () => void): void {
  try {
    action();
  } catch {
    return;
  }
}

function listKey(tab: string, func: string): string {
  return `${tab}|${func}`;
}

function tabData(
  url: string,
  func: string | null,
  lastActive: number,
  opener: string | null = null,
): WorkspaceTabData {
  return opener === null ? { url, func, lastActive } : { url, func, lastActive, opener };
}

function dataOf(tab: PhxTab): WorkspaceTabData | null {
  return isTabData(tab.data) ? tab.data : null;
}

function urlOf(tab: PhxTab): string | null {
  return dataOf(tab)?.url ?? null;
}

function funcOf(tab: PhxTab): string | null {
  return dataOf(tab)?.func ?? null;
}

function openerOf(tab: PhxTab): string | null {
  return dataOf(tab)?.opener ?? null;
}

function lastActiveOf(tab: PhxTab): number {
  return dataOf(tab)?.lastActive ?? 0;
}

function isUnnamed(label: string, data: WorkspaceTabData): boolean {
  return data.provisional === 'loading' || label === data.func;
}

function marked(data: WorkspaceTabData, previous: WorkspaceTabData | null): WorkspaceTabData {
  return {
    ...data,
    ...(previous?.failed === true ? { failed: true } : {}),
    ...(previous?.provisional === undefined ? {} : { provisional: previous.provisional }),
  };
}

function rightOf(tabs: PhxTab[], id: string): PhxTab[] {
  const trial = new PhxTabsService();
  trial.tabs.set(tabs);
  trial.closeRight(id);
  return tabs.filter((tab) => !trial.has(tab.id));
}

function recencyOf(tabs: readonly PhxTab[]): number {
  return Math.max(...tabs.map(lastActiveOf));
}

function withoutNumber(detail: string | undefined, traits: readonly (string | null)[]): string {
  return (detail?.split(DETAIL_SEPARATOR) ?? [])
    .filter((part) => traits.includes(part))
    .join(DETAIL_SEPARATOR);
}

function tabNumber(value: unknown): number | null {
  const number = typeof value === 'string' ? Number(value) : NaN;
  return Number.isSafeInteger(number) && number >= 2 && String(number) === value ? number : null;
}

@Injectable({ providedIn: 'root' })
export class KeelWorkspace implements KeelWorkspaceHost {
  private readonly router = inject(Router);
  private readonly boot = inject(KeelBoot);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly tabs = inject(PhxTabsService);
  private readonly areas = inject(KeelTabAreas);
  private readonly kept = inject(KeelKeptScreens);
  private readonly confirms = inject(PhxConfirmService);
  private readonly names = inject(KeelChoiceNames);
  private readonly lists = signal<Record<string, WorkspaceListState>>({});
  private readonly refreshed = new Subject<void>();
  private readonly untitled = new Set<string>();
  private readonly storageKey = computed(() => {
    const principal = this.boot.principal();
    return principal === null ? null : `${WORKSPACE_STORAGE_PREFIX}${principal.id}`;
  });
  private loaded: string | null = null;
  private pending = false;
  private expected: PendingTab | null = null;
  private shown: ShownScreen | null = null;
  private stale: KeelScreenComponent | null = null;
  private agreed: string | null = null;
  private consented: KeelScreenComponent | null = null;
  private closingQuestion: PhxConfirmRef | null = null;
  private routeQuestion: RouteQuestion | null = null;

  private readonly heads = computed((): ReadonlyMap<string | null, PhxTab[]> => {
    const areas = this.areas.areas();
    const heads = new Map<string | null, PhxTab[]>();
    for (const block of blocksOf(this.tabs.tabs())) {
      if (funcOf(block[0]) !== null) {
        const area = areaOfBlock(areas, block);
        heads.set(area, [...(heads.get(area) ?? []), block[0]]);
      }
    }
    return heads;
  });
  private readonly shelved = computed((): PhxTab[] =>
    this.tabs.closed().flatMap(({ tab }) => {
      const data = dataOf(tab);
      return data === null || !this.stillOffered(data)
        ? []
        : [{ ...tab, label: this.closedLabel(tab.label, data) }];
    }),
  );
  private readonly peers = computed((): ReadonlyMap<string | null, PhxTab[]> => {
    const peers = new Map(this.heads());
    for (const tab of this.shelved()) {
      const area = dataOf(tab)?.closed?.area ?? null;
      const peer = { ...tab, id: `${CLOSED_PEER_PREFIX}${tab.id}` };
      peers.set(area, [...(peers.get(area) ?? []), peer]);
    }
    return peers;
  });

  readonly refreshes: Observable<void> = this.refreshed.asObservable();
  readonly details = computed(() => this.detailsAmong(this.heads()));
  readonly strip = computed(() => this.detailed(this.areas.strip()));
  readonly closedTabs = computed((): PhxClosedTab[] => {
    const areas = this.areas.areas();
    const details = this.detailsAmong(this.peers());
    return this.shelved().map((tab) => {
      const data = dataOf(tab);
      const area = areas.find((item) => item.id === data?.closed?.area);
      const detail = withoutNumber(
        details.get(`${CLOSED_PEER_PREFIX}${tab.id}`),
        this.traitsFor(tab),
      );
      const icon = this.iconOf(data?.func ?? null) ?? area?.icon ?? null;
      const place = areas.length > 1 && area !== undefined ? this.i18n.t(area.label) : null;
      return {
        id: tab.id,
        label: tab.label,
        ...(detail === '' ? {} : { detail }),
        ...(icon === null ? {} : { icon }),
        ...(place === null ? {} : { place }),
      };
    });
  });
  readonly wantedSwitchers = computed((): string[] => {
    const menu = this.boot.menu();
    const wanted = new Set<string>();
    for (const [area, tabs] of this.peers()) {
      const values = new Map<string, Set<string>>();
      for (const tab of tabs) {
        const source = this.traitSource(tab);
        const choice = source === null ? null : switcherChoiceOf(menu, source);
        if (choice === null) {
          continue;
        }
        const key = JSON.stringify([area, tab.label, choice.func]);
        const seen = (values.get(key) ?? new Set<string>()).add(choice.value);
        values.set(key, seen);
        if (seen.size > 1) {
          wanted.add(choice.func);
        }
      }
    }
    return [...wanted];
  });

  constructor() {
    effect(() => {
      const key = this.storageKey();
      untracked(() => this.hydrate(key));
    });
    const meta = computed(() => this.boot.payload()?.meta ?? null);
    effect(() => {
      meta();
      untracked(() => this.kept.clear());
    });
    effect(() => {
      if (this.i18n.lang() !== null) {
        untracked(() => this.speak());
      }
    });
    effect(() => {
      this.tabs.tabs();
      this.tabs.activeId();
      this.tabs.closed();
      this.lists();
      untracked(() => this.persist());
    });
    this.router.events
      .pipe(
        filter((event): event is NavigationEnd => event instanceof NavigationEnd),
        takeUntilDestroyed(),
      )
      .subscribe((event) => {
        this.stale = null;
        this.forgetConsent();
        this.arrive(event.urlAfterRedirects, this.takeExpectation());
      });
    this.router.events.pipe(filter(isAbandoned), takeUntilDestroyed()).subscribe((event) => {
      if (!isSuperseded(event) || this.expected?.url === null) {
        this.expected = null;
      }
      if (this.routeQuestion?.navigation === event.id) {
        this.routeQuestion.ref.cancel();
      }
      if (!isContinued(event)) {
        this.forgetConsent();
      }
    });
    this.router.events
      .pipe(
        filter((event): event is NavigationStart => event instanceof NavigationStart),
        takeUntilDestroyed(),
      )
      .subscribe((event) => {
        this.kept.settle();
        if (event.navigationTrigger === 'popstate') {
          this.expected = this.stepped(event.url);
        } else if ((this.expected?.url ?? event.url) !== event.url) {
          this.expected = null;
        }
      });
    const view = inject(DOCUMENT).defaultView;
    if (view !== null) {
      fromEvent(view, 'beforeunload')
        .pipe(takeUntilDestroyed())
        .subscribe((event) => {
          if (this.tabs.tabs().some((tab) => this.holdsInput(tab.id))) {
            event.preventDefault();
          }
        });
    }
  }

  openFunc(entry: MenuTarget): Promise<boolean> {
    const area = this.areas.ofFunc(entry.func);
    const shown = this.tabShowing(entry, area);
    return shown === null
      ? this.takeOver(entry.url, this.currentTab(area))
      : this.returnTo(shown, entry);
  }

  reopen(entry: MenuTarget): Promise<boolean> {
    const last = this.latestTab(entry);
    return last === null ? this.openFromMenu(entry.url) : this.returnTo(last, entry);
  }

  latestTab(entry: MenuTarget): PhxTab | null {
    return latestOf(this.tabsOf(entry));
  }

  openFromMenu(url: string, replaceUrl = false): Promise<boolean> {
    return this.land(url, { tab: this.homeOf(url), replaceUrl });
  }

  amend(url: string): Promise<boolean> {
    return this.land(url, { tab: this.tabs.activeId(), replaceUrl: true });
  }

  async replace(url: string): Promise<boolean> {
    const address = this.address(url);
    const from = this.routedTab();
    const spent = from !== null && !anchored(from) && !this.isSectionTab(from) ? from : null;
    const held = this.tabs.tabs().find((tab) => urlOf(tab) === address);
    const tab = held?.id ?? this.homeOf(address);
    const arrived = await this.land(address, { tab, replaceUrl: true });
    if (arrived && spent !== null && spent.id !== this.tabs.activeId()) {
      this.drop([spent], false);
    }
    return arrived;
  }

  openInNewTab(entry: MenuEntry): Promise<boolean> {
    const active = this.tabs.activeId();
    const block = active === null ? [] : blockOf(this.tabs.tabs(), active);
    const url = this.freeAddress(entry.url);
    return this.land(url, { tab: this.homeOf(url), after: block[block.length - 1]?.id ?? null });
  }

  address(url: string): string {
    const tree = this.router.parseUrl(url);
    const func = screenFunc(tree);
    const section = func === null ? null : sectionOf(this.boot.menu(), func);
    const active = this.tabs.activeId();
    if (section === null || active === null || Object.hasOwn(tree.queryParams, TAB_PARAM)) {
      return url;
    }
    const block = blockOf(this.tabs.tabs(), active);
    const own = block
      .slice(0, block.findIndex((tab) => tab.id === active) + 1)
      .reverse()
      .find(
        (tab) =>
          this.sectionPathOf(tab) === section.path &&
          (section.own_menu !== true || funcOf(tab) === func),
      );
    const address = own === undefined ? null : urlOf(own);
    return address === null ? url : this.numbered(url, this.tabNumberOf(address));
  }

  detailed(tabs: readonly PhxTab[]): PhxTab[] {
    const details = this.details();
    return tabs.map((tab) => {
      const detail = details.get(tab.id);
      return detail === undefined ? tab : { ...tab, detail };
    });
  }

  restore(id: string): Promise<boolean> {
    const tab = this.tabs.closed().find((entry) => entry.tab.id === id)?.tab;
    const data = tab === undefined ? null : dataOf(tab);
    if (data === null || data.func === null || !this.stillOffered(data)) {
      return Promise.resolve(false);
    }
    const open = this.openAt(data.url, data.func);
    if (open !== null) {
      this.tabs.forget(id);
      return this.activate(open);
    }
    const url = this.freeAddress(data.url);
    return this.land(url, { tab: this.homeOf(url), restoring: id, returning: true });
  }

  activate(tab: PhxTab): Promise<boolean> {
    const url = urlOf(tab);
    return url === null ? Promise.resolve(false) : this.land(url, { tab: tab.id, returning: true });
  }

  close(tab: PhxTab): void {
    if (anchored(tab)) {
      return;
    }
    this.unlessUnsaved(fromInBlock(this.tabs.tabs(), tab.id), () => this.shut(tab));
  }

  private shut(tab: PhxTab): void {
    const routed = this.routedTab()?.id ?? null;
    const closing = fromInBlock(this.tabs.tabs(), tab.id);
    const target =
      previousInBlock(this.tabs.tabs(), tab.id) ?? neighbourOf(this.areas.around(tab.id), closing);
    this.drop(closing, true);
    if (closing.some((item) => item.id === routed)) {
      this.retreat(target);
    }
  }

  closeOthers(tab: PhxTab): void {
    const spared = new Set(blockOf(this.tabs.tabs(), tab.id).map((item) => item.id));
    const others = this.areas
      .around(tab.id)
      .filter((item) => !anchored(item) && !spared.has(item.id));
    this.unlessUnsaved(others, () => {
      this.drop(others, true);
      this.tabs.activate(tab.id);
      void this.activate(tab);
    });
  }

  closeRight(tab: PhxTab): void {
    const right = rightOf(this.areas.around(tab.id), tab.id);
    this.unlessUnsaved(right, () => {
      const routed = this.routedTab()?.id;
      this.drop(right, true);
      if (right.some((item) => item.id === routed)) {
        this.tabs.activate(tab.id);
        this.retreat(tab);
      }
    });
  }

  move({ tab, before }: PhxTabMove): void {
    this.tabs.move(tab.id, before?.id ?? null);
  }

  pin({ tab, pinned }: PhxTabPin): void {
    this.tabs.pin(tab.id, pinned);
  }

  closeAll(): void {
    const shown = this.areas.strip();
    const closing = shown.filter((tab) => !anchored(tab));
    this.unlessUnsaved(closing, () => {
      const routed = this.routedTab()?.id;
      this.drop(closing, true);
      if (closing.some((tab) => tab.id === routed)) {
        this.retreat(shown.find(anchored) ?? null);
      }
    });
  }

  refresh(): void {
    this.refreshed.next();
  }

  retitle(func: string, title: string, failed = false, replace = false): void {
    const active = this.tabs.activeTab();
    const data = active === null ? null : dataOf(active);
    if (active === null || data === null || data.func !== func) {
      return;
    }
    if (
      !replace &&
      active.label !== func &&
      data.provisional === undefined &&
      data.failed !== true
    ) {
      return;
    }
    const kept = tabData(data.url, data.func, data.lastActive, data.opener ?? null);
    this.tabs.update(active.id, { label: title, data: failed ? { ...kept, failed } : kept });
  }

  activeId(): string | null {
    return this.tabs.activeId();
  }

  expectChild(openerId: string | null, label?: string): void {
    const opener = openerId !== null && this.tabs.has(openerId) ? openerId : null;
    this.expected = {
      opener,
      label: label ?? null,
      after: null,
      tab: null,
      url: null,
      spent: null,
      restoring: null,
    };
  }

  canLeave(): boolean {
    return this.leavable() !== null;
  }

  leaveChild(): boolean {
    const tab = this.leavable();
    if (tab === null) {
      return false;
    }
    const behind = fromInBlock(this.tabs.tabs(), tab.id).filter((item) => item.id !== tab.id);
    this.unlessUnsaved(behind, () => this.retreatFrom(tab));
    return true;
  }

  private retreatFrom(tab: PhxTab): void {
    const opener = openerOf(tab);
    const closing = fromInBlock(this.tabs.tabs(), tab.id);
    const target =
      this.tabs.tabs().find((item) => item.id === opener && !closing.includes(item)) ??
      previousInBlock(this.tabs.tabs(), tab.id) ??
      neighbourOf(this.areas.around(tab.id), closing);
    this.drop(closing, false);
    this.retreat(target);
  }

  agree(): void {
    this.agreed = this.shown?.url ?? null;
  }

  confirmDiscard(): Promise<boolean> {
    return this.sessionHolds() ? this.askClosing(1) : Promise.resolve(true);
  }

  signOut(proceed: () => void): void {
    this.unlessUnsaved(this.sessionHolds() ? this.tabs.tabs() : [], () => {
      this.agree();
      proceed();
    });
  }

  allowsLeaving(screen: KeelScreenComponent, next: string): boolean | Promise<boolean> {
    const shown = this.shown;
    if (
      shown === null ||
      screen === this.stale ||
      !this.sessionHolds() ||
      !this.tabs.has(shown.tab) ||
      this.agreed === shown.url ||
      !screen.unsaved()
    ) {
      return true;
    }
    const target = this.locate(next, this.expected)?.id ?? null;
    if (target !== null && target !== shown.tab) {
      this.kept.depart(shown.tab, shown.url);
      return true;
    }
    if (next === shown.url || this.consented === screen) {
      return true;
    }
    return this.askRoute(1).then((leave) => {
      if (leave) {
        this.consented = screen;
      }
      return leave;
    });
  }

  allowsEntering(url: string): boolean | Promise<boolean> {
    if (!this.sessionHolds()) {
      return true;
    }
    const place = this.locate(url, this.expected);
    if (place === null || place.func === null) {
      return true;
    }
    const func = place.func;
    const enter = (): true => {
      this.kept.expect(place.id, url);
      return true;
    };
    const lost = this.lostOnArrival(place.id, func, url).filter((tab) => this.holdsInput(tab.id));
    return lost.length === 0
      ? enter()
      : this.askRoute(lost.length).then((leave) => leave && enter());
  }

  listName(func: string, params: Record<string, unknown>): string {
    const children = sectionOf(this.boot.menu(), func)?.children ?? [];
    const [value] = growingItems(children).flatMap(({ growth }) => {
      const held = params[growth.param];
      return typeof held === 'string' && held !== '' ? [held] : [];
    });
    return value === undefined ? func : `${func}:${encodeURIComponent(value)}`;
  }

  listState(tab: string, func: string): WorkspaceListState | null {
    return this.lists()[listKey(tab, func)] ?? null;
  }

  saveListState(tab: string, func: string, state: WorkspaceListState): void {
    this.lists.update((lists) => ({ ...lists, [listKey(tab, func)]: state }));
  }

  private sessionHolds(): boolean {
    const key = this.storageKey();
    return key !== null && key === this.loaded;
  }

  private forgetConsent(): void {
    this.agreed = null;
    this.consented = null;
  }

  private holdsInput(id: string): boolean {
    if (this.kept.unsaved(id)) {
      return true;
    }
    if (this.shown?.tab !== id) {
      return false;
    }
    const screen = this.kept.current();
    return screen !== null && screen !== this.stale && screen.unsaved();
  }

  private lostOnArrival(id: string, func: string, url: string): PhxTab[] {
    const held = this.tabs.tabs().find((tab) => tab.id === id);
    if (held !== undefined) {
      const kept = this.kept.urlOf(id);
      return kept !== null && kept !== url ? [held] : [];
    }
    const expected = this.expected;
    const opener = expected?.opener === id ? null : (expected?.opener ?? null);
    const parent = this.parentFor(opener ?? undefined);
    const tabs = this.tabs.tabs();
    if (parent === null) {
      const spent = this.spentBy(expected);
      const staying = tabs.filter((tab) => !spent.includes(tab));
      return [...spent, ...this.evicted(staying, expected?.after ?? null, this.areas.ofFunc(func))];
    }
    const replaced = this.replacedBy(parent);
    const left = tabs.filter((tab) => !replaced.includes(tab));
    return [...replaced, ...this.evicted(left, parent, this.areas.of(parent))];
  }

  private unlessUnsaved(closing: readonly PhxTab[], action: () => void): void {
    const unsaved = closing.filter((tab) => this.holdsInput(tab.id)).length;
    if (unsaved === 0) {
      action();
      return;
    }
    void this.askClosing(unsaved).then((leave) => {
      if (leave) {
        action();
      }
    });
  }

  private askClosing(count: number): Promise<boolean> {
    this.closingQuestion = this.ask(count);
    return this.closingQuestion.afterClosed.then((result) => result.confirmed);
  }

  private askRoute(count: number): Promise<boolean> {
    const navigation = this.router.getCurrentNavigation()?.id;
    const ref = this.ask(count);
    this.routeQuestion = navigation === undefined ? null : { navigation, ref };
    return ref.afterClosed.then(
      (result) => result.confirmed && this.router.getCurrentNavigation()?.id === navigation,
    );
  }

  private ask(count: number): PhxConfirmRef {
    return this.confirms.open({
      title: this.i18n.t(UNSAVED_TITLE_KEY),
      text:
        count > 1 ? this.i18n.t(UNSAVED_TEXT_MANY_KEY, { count }) : this.i18n.t(UNSAVED_TEXT_KEY),
      confirmLabel: this.i18n.t(UNSAVED_LEAVE_KEY),
      cancelLabel: this.i18n.t(UNSAVED_STAY_KEY),
      destructive: true,
    });
  }

  private takeExpectation(): PendingTab | null {
    const expected = this.expected;
    this.expected = null;
    return expected;
  }

  private returnTo(tab: PhxTab, entry: MenuTarget): Promise<boolean> {
    const held = urlOf(tab);
    if (held === null) {
      return this.openFromMenu(entry.url);
    }
    const url =
      funcOf(tab) === entry.func &&
      this.carries(held, entry.url) &&
      !this.widens(held, entry) &&
      !this.outgrows(held, entry)
        ? held
        : this.numbered(entry.url, this.tabNumberOf(held));
    if (url !== held) {
      return this.openFromMenu(url);
    }
    return tab.id === this.tabs.activeId() && this.kept.current()?.holdsPanel() === true
      ? this.openFromMenu(this.withoutPanel(held))
      : this.activate(tab);
  }

  private changeable(tab: PhxTab, area: string | null): boolean {
    return !anchored(tab) && this.areas.of(tab.id) === area;
  }

  private currentTab(area: string | null): PhxTab | null {
    const active = this.tabs.activeTab();
    return active !== null && this.changeable(active, area)
      ? active
      : latestOf(this.tabs.tabs().filter((tab) => this.changeable(tab, area)));
  }

  private tabShowing(entry: MenuTarget, area: string | null): PhxTab | null {
    const active = this.tabs.activeTab();
    if (active === null) {
      return this.latestTab(entry);
    }
    const own = this.tabsOf(entry);
    if (own.some((tab) => tab.id === active.id)) {
      return active;
    }
    const tabs = this.tabs.tabs();
    const beside =
      previousInBlock(tabs, active.id) === null
        ? null
        : latestOf(blockOf(tabs, active.id).filter((tab) => own.includes(tab)));
    if (beside !== null) {
      return beside;
    }
    return this.changeable(active, area) ? null : latestOf(own);
  }

  private takeOver(url: string, current: PhxTab | null): Promise<boolean> {
    const address = this.freeAddress(url);
    return current === null
      ? this.openFromMenu(address)
      : this.land(address, { tab: this.homeOf(address), after: current.id, spent: current.id });
  }

  private stepped(url: string): PendingTab | null {
    const place = this.locate(url);
    if (place === null || place.func === null || this.tabs.has(place.id)) {
      return null;
    }
    const current = this.currentTab(this.areas.ofFunc(place.func));
    return current === null
      ? null
      : {
          opener: null,
          label: null,
          after: current.id,
          tab: place.id,
          url,
          spent: current.id,
          restoring: null,
        };
  }

  private spentBy(expected: PendingTab | null): PhxTab[] {
    const spent = expected?.spent ?? null;
    return spent === null ? [] : fromInBlock(this.tabs.tabs(), spent);
  }

  private land(
    url: string,
    { tab, after = null, spent = null, replaceUrl = false, returning = false, restoring }: Landing,
  ): Promise<boolean> {
    const wanted = this.router.serializeUrl(this.router.parseUrl(url));
    this.expected = {
      opener: null,
      label: null,
      after,
      tab,
      url: wanted,
      spent,
      restoring: restoring ?? null,
    };
    const switching = tab !== null && wanted === this.router.url && this.tabs.activeId() !== tab;
    const extras: NavigationBehaviorOptions = {
      ...(replaceUrl ? { replaceUrl } : {}),
      ...(returning ? { state: { [RETURN_STATE]: true } } : {}),
      ...(switching ? { onSameUrlNavigation: 'reload' as const } : {}),
    };
    return Object.keys(extras).length === 0
      ? this.router.navigateByUrl(url)
      : this.router.navigateByUrl(url, extras);
  }

  private arrive(url: string, expected: PendingTab | null): void {
    const place = this.locate(url, expected);
    this.shown = place === null ? null : { tab: place.id, url };
    if (place === null) {
      return;
    }
    this.kept.discard(place.id);
    const restoring = expected?.restoring ?? null;
    if (restoring !== null) {
      this.bringBack(restoring, place.id, url);
    }
    const now = Date.now();
    if (place.func === null) {
      if (hasDashboard(this.boot.payload())) {
        this.show(
          { id: HOME_TAB_ID, label: this.i18n.t(HOME_TITLE_KEY), icon: HOME_ICON, fixed: true },
          tabData(HOME_URL, null, now),
        );
      }
      return;
    }
    const opener = expected?.opener ?? null;
    const data = tabData(url, place.func, now, opener === place.id ? null : opener);
    const given = expected?.label ?? null;
    const awaited =
      given === null && !this.tabs.has(place.id) && this.canAskTitle(place.func, place.id);
    const spent = this.spentBy(expected);
    this.show(
      {
        id: place.id,
        label: awaited ? this.i18n.t(LOADING_KEY) : (given ?? this.labelOf(place.func)),
      },
      awaited ? { ...data, provisional: 'loading' } : data,
      expected?.after ?? null,
      spent,
    );
    if (spent.length > 0) {
      this.drop(spent, false);
    }
    this.areas.visit(place.id);
    if (awaited) {
      this.askTitle(place.func);
    }
  }

  private bringBack(closed: string, id: string, url: string): void {
    const entry = this.tabs.closed().find((item) => item.tab.id === closed);
    const data = entry === undefined ? null : dataOf(entry.tab);
    if (entry === undefined || data === null || data.func === null || this.tabs.has(id)) {
      return;
    }
    const icon = this.iconOf(data.func);
    const tab: WorkspaceTab = {
      id,
      label: this.closedLabel(entry.tab.label, data),
      ...(icon === null ? {} : { icon }),
      data: marked(tabData(url, data.func, Date.now()), data),
    };
    this.makeRoom(null, this.areas.ofFunc(data.func));
    this.tabs.closed.update((entries) => [
      { tab, before: entry.before },
      ...entries.filter((item) => item.tab.id !== closed && item.tab.id !== id),
    ]);
    this.tabs.reopen(id);
    const lists = Object.entries(data.closed?.lists ?? {}).map(
      ([savedAs, state]) => [listKey(id, savedAs), state] as const,
    );
    this.lists.update((held) => ({ ...held, ...Object.fromEntries(lists) }));
    this.repair([tab]);
  }

  private canAskTitle(func: string, id: string | null = null): boolean {
    const unlisted = this.itemOf(func) === null || (id !== null && this.apart(id, func));
    return unlisted && !this.boot.views().includes(func);
  }

  private askTitle(func: string): void {
    if (this.i18n.lang() === null) {
      this.untitled.add(func);
      return;
    }
    void this.descriptors.get(func).then(
      (descriptor) => this.nameTabs(func, descriptor.ui?.title ?? null),
      () => this.nameTabs(func, null),
    );
  }

  private nameTabs(func: string, own: string | null): void {
    const key = titleKeyOf(this.boot.menu(), func, own);
    const title = key === null ? null : this.i18n.t(key);
    for (const tab of this.tabs.tabs()) {
      const data = dataOf(tab);
      if (data === null || data.func !== func || !isUnnamed(tab.label, data)) {
        continue;
      }
      const provisional = title === null ? undefined : 'title';
      this.tabs.update(tab.id, { label: title ?? func, data: { ...data, provisional } });
    }
  }

  private show(
    candidate: PhxTab,
    data: WorkspaceTabData,
    after: string | null = null,
    spent: readonly PhxTab[] = [],
  ): void {
    if (this.tabs.has(candidate.id)) {
      const existing = this.tabs.tabs().find((tab) => tab.id === candidate.id);
      const opener = data.opener ?? (existing === undefined ? null : openerOf(existing));
      const kept = tabData(data.url, data.func, data.lastActive, opener);
      const previous = existing === undefined ? null : dataOf(existing);
      if (
        previous !== null &&
        previous.func !== data.func &&
        this.isSectionTab({ ...candidate, data })
      ) {
        const block = previousInBlock(this.tabs.tabs(), candidate.id) !== null;
        const icon = block ? null : this.iconOf(data.func);
        this.tabs.update(candidate.id, {
          label: candidate.label,
          icon: icon ?? undefined,
          data: kept,
        });
      } else {
        this.tabs.update(candidate.id, { data: marked(kept, previous) });
      }
    } else if (candidate.fixed) {
      this.tabs.open({ ...candidate, data }, false);
    } else {
      const parent = this.parentFor(data.opener);
      if (parent === null) {
        this.makeRoom(after, data.func === null ? null : this.areas.ofFunc(data.func), spent);
        const icon = this.iconOf(data.func);
        this.tabs.open({ ...candidate, ...(icon === null ? {} : { icon }), data }, false, after);
      } else {
        this.adopt(parent, { ...candidate, data });
      }
    }
    this.tabs.activate(candidate.id);
  }

  private parentFor(opener: string | undefined): string | null {
    const tab = this.tabs.tabs().find((item) => item.id === opener);
    return tab === undefined || tab.fixed ? null : tab.id;
  }

  private replacedBy(opener: string): PhxTab[] {
    const replaced = nextInBlock(this.tabs.tabs(), opener);
    return replaced === null ? [] : fromInBlock(this.tabs.tabs(), replaced.id);
  }

  private adopt(opener: string, child: WorkspaceTab): void {
    this.drop(this.replacedBy(opener), false);
    this.makeRoom(opener, this.areas.of(opener));
    const group = this.tabs.tabs().find((tab) => tab.id === opener)?.group ?? opener;
    this.tabs.update(opener, { group });
    this.tabs.open({ ...child, group }, false, opener);
  }

  private makeRoom(keep: string | null, area: string | null, spent: readonly PhxTab[] = []): void {
    const staying = this.tabs.tabs().filter((tab) => !spent.includes(tab));
    this.drop(this.evicted(staying, keep, area), true);
  }

  private evicted(tabs: readonly PhxTab[], keep: string | null, area: string | null): PhxTab[] {
    const spared = [this.tabs.activeId(), keep];
    const holds = (block: readonly PhxTab[]): number =>
      Number(block.some((tab) => this.holdsInput(tab.id)));
    const evicted: PhxTab[] = [];
    let left = tabs;
    for (;;) {
      const loose = blocksOf(left).filter(
        (block) => !anchored(block[0]) && areaOfBlock(this.areas.areas(), block) === area,
      );
      if (loose.flat().length < WORKSPACE_LIMIT) {
        break;
      }
      const [victim] = loose
        .filter((block) => !block.some((tab) => spared.includes(tab.id)))
        .sort(
          (first, second) => holds(first) - holds(second) || recencyOf(first) - recencyOf(second),
        );
      if (victim === undefined) {
        break;
      }
      evicted.push(...victim);
      left = left.filter((tab) => !victim.includes(tab));
    }
    return evicted;
  }

  private drop(tabs: readonly PhxTab[], remember: boolean): void {
    const active = this.tabs.activeId();
    if (tabs.some((tab) => tab.id === active)) {
      this.tabs.activeId.set(null);
    }
    for (const tab of [...tabs].reverse()) {
      if (remember) {
        this.shelve(tab);
      } else {
        this.tabs.close(tab.id, false);
      }
    }
    this.prune();
  }

  private shelve(tab: PhxTab): void {
    const data = dataOf(tab);
    if (data === null || data.func === null || data.failed === true) {
      this.tabs.close(tab.id, false);
      return;
    }
    const id = this.tabs.has(data.url) ? tab.id : data.url;
    const closed: WorkspaceClosedData = {
      area: this.areas.of(tab.id),
      listed: this.offered(data.func),
      lists: this.listsOf(tab.id),
    };
    const label = this.storedLabel(tab.label, data.func);
    this.tabs.tabs.update((tabs) =>
      tabs.map((item) =>
        item.id === tab.id ? { ...item, id, label, data: { ...data, closed } } : item,
      ),
    );
    this.tabs.close(id);
  }

  private listsOf(tab: string): Record<string, WorkspaceListState> {
    return Object.fromEntries(
      Object.entries(this.lists())
        .filter(([key]) => tabOfListKey(key) === tab)
        .map(([key, state]) => [key.slice(tab.length + 1), state]),
    );
  }

  private storedLabel(label: string, func: string): string {
    const item = this.itemOf(func);
    return item !== null && this.i18n.has(item.label) && this.i18n.t(item.label) === label
      ? item.label
      : label;
  }

  private closedLabel(label: string, data: WorkspaceTabData): string {
    if (data.func === null) {
      return label;
    }
    if (isUnnamed(label, data)) {
      return this.labelOf(data.func);
    }
    return this.itemOf(data.func)?.label === label ? this.i18n.t(label) : label;
  }

  private offered(func: string): boolean {
    return this.itemOf(func) !== null || this.boot.views().includes(func);
  }

  private stillOffered(data: WorkspaceTabData): boolean {
    return data.func !== null && (data.closed?.listed !== true || this.offered(data.func));
  }

  private openAt(url: string, func: string): PhxTab | null {
    const home = sectionOf(this.boot.menu(), func) === null ? this.homeOf(url) : null;
    return this.tabs.tabs().find((tab) => urlOf(tab) === url || tab.id === home) ?? null;
  }

  private traitSource(tab: PhxTab): TraitSource | null {
    const data = dataOf(tab);
    if (data === null || data.func === null) {
      return null;
    }
    const query = this.router.parseUrl(data.url).queryParams;
    const savedAs = this.listName(data.func, query);
    const list =
      data.closed === undefined
        ? this.listState(tab.id, savedAs)
        : (data.closed.lists[savedAs] ?? null);
    return { func: data.func, query, list };
  }

  private traitsFor(tab: PhxTab): (string | null)[] {
    const source = this.traitSource(tab);
    const words: TraitWords = {
      menu: this.boot.menu(),
      translate: (key) => this.i18n.t(key),
      names: this.names,
    };
    return source === null ? [] : traitsOf(source, words);
  }

  private detailsAmong(
    groups: ReadonlyMap<string | null, readonly PhxTab[]>,
  ): ReadonlyMap<string, string> {
    return new Map(
      [...groups.values()].flatMap((tabs) => [
        ...phxTabDetails(tabs, (tab) => this.traitsFor(tab)),
      ]),
    );
  }

  private retreat(target: PhxTab | null): void {
    if (target === null || urlOf(target) === null) {
      void this.router.navigateByUrl(HOME_URL);
    } else {
      void this.activate(target);
    }
  }

  private leavable(): PhxTab | null {
    const tab = this.routedTab();
    if (tab === null || anchored(tab) || funcOf(tab) === null || this.isSectionTab(tab)) {
      return null;
    }
    return tab;
  }

  private routedTab(): PhxTab | null {
    const active = this.tabs.activeTab();
    if (active !== null && urlOf(active) === this.router.url) {
      return active;
    }
    const place = this.locate(this.router.url);
    return this.tabs.tabs().find((tab) => tab.id === place?.id) ?? null;
  }

  private locate(url: string, expected: PendingTab | null = null): Place | null {
    const tree = this.router.parseUrl(url);
    const segments = tree.root.children[PRIMARY_OUTLET]?.segments ?? [];
    if (segments.length === 0) {
      return { id: HOME_TAB_ID, func: null };
    }
    const func = screenFunc(tree);
    if (func === null) {
      return null;
    }
    const own = this.tabId([`/${SCREEN_PATH}`, func], tree.queryParams);
    const home = this.homeOf(url) ?? own;
    const opener = expected?.opener ?? null;
    if (opener !== null) {
      return { id: this.staysInProduct(opener, func) ? own : this.heldId(home, url), func };
    }
    return { id: this.tabFor(url, own, home, expected), func };
  }

  private staysInProduct(opener: string, func: string): boolean {
    const section = sectionOf(this.boot.menu(), func);
    if (section?.own_menu !== true) {
      return false;
    }
    const block = blockOf(this.tabs.tabs(), opener);
    return block
      .slice(0, block.findIndex((tab) => tab.id === opener) + 1)
      .some((tab) => this.sectionPathOf(tab) === section.path);
  }

  private tabFor(url: string, own: string, home: string, expected: PendingTab | null): string {
    if (expected !== null && expected.tab !== null && expected.url === url) {
      return expected.tab;
    }
    if (this.tabs.activeId() === own) {
      return own;
    }
    if (own === home) {
      return this.heldId(home, url);
    }
    const [held] = this.tabs
      .tabs()
      .filter((tab) => urlOf(tab) === url)
      .sort((first, second) => lastActiveOf(second) - lastActiveOf(first));
    return held?.id ?? home;
  }

  private homeOf(url: string): string | null {
    const tree = this.router.parseUrl(url);
    const func = screenFunc(tree);
    if (func === null) {
      return null;
    }
    const section = sectionOf(this.boot.menu(), func);
    return section === null
      ? this.tabId([`/${SCREEN_PATH}`, func], tree.queryParams)
      : this.numbered(sectionHome(section, func), tabNumber(tree.queryParams[TAB_PARAM]));
  }

  private apart(id: string, func: string): boolean {
    const section = sectionOf(this.boot.menu(), func);
    return section !== null && id.split('?')[0] !== sectionHome(section, func);
  }

  private isSectionTab(tab: PhxTab): boolean {
    const func = funcOf(tab);
    return func !== null && sectionOf(this.boot.menu(), func) !== null && !this.apart(tab.id, func);
  }

  private heldId(id: string, url: string): string {
    if (this.tabs.has(id)) {
      return id;
    }
    return this.tabs.tabs().find((tab) => urlOf(tab) === url)?.id ?? id;
  }

  private tabId(commands: string[], params: Params): string {
    const kept: Params = Object.fromEntries(
      Object.keys(params)
        .filter((key) => key !== SELECTED_PARAM && key !== AT_PARAM)
        .filter((key) => key !== TAB_PARAM || tabNumber(params[key]) !== null)
        .sort()
        .map((key) => [key, params[key]]),
    );
    return this.router.serializeUrl(this.router.createUrlTree(commands, { queryParams: kept }));
  }

  private withoutPanel(url: string): string {
    const tree = this.router.parseUrl(url);
    tree.queryParams = Object.fromEntries(
      Object.entries(tree.queryParams).filter(
        ([key]) => key !== SELECTED_PARAM && key !== AT_PARAM,
      ),
    );
    tree.fragment = null;
    return this.router.serializeUrl(tree);
  }

  private isOpen(url: string): boolean {
    const home = this.homeOf(url);
    return (
      home !== null &&
      (this.tabs.has(home) ||
        this.tabs
          .tabs()
          .some((tab) => urlOf(tab) === url && !this.apart(tab.id, funcOf(tab) ?? '')))
    );
  }

  private freeAddress(url: string): string {
    let free = url;
    for (let number = 2; this.isOpen(free); number++) {
      free = this.numbered(url, number);
    }
    return free;
  }

  private numbered(url: string, number: number | null): string {
    if (number === null) {
      return url;
    }
    const tree = this.router.parseUrl(url);
    tree.queryParams = { ...tree.queryParams, [TAB_PARAM]: String(number) };
    return this.router.serializeUrl(tree);
  }

  private tabNumberOf(url: string): number | null {
    return tabNumber(this.router.parseUrl(url).queryParams[TAB_PARAM]);
  }

  private sectionPathOf(tab: PhxTab): string | null {
    const func = funcOf(tab);
    return func === null ? null : (sectionOf(this.boot.menu(), func)?.path ?? null);
  }

  private tabsOf(entry: MenuTarget): PhxTab[] {
    const section = sectionOf(this.boot.menu(), entry.func);
    const tabs = this.tabs.tabs();
    return tabs.filter((tab) =>
      section === null
        ? funcOf(tab) === entry.func && previousInBlock(tabs, tab.id) === null
        : this.sectionPathOf(tab) === section.path &&
          this.isSectionTab(tab) &&
          (section.own_menu !== true || funcOf(tab) === entry.func),
    );
  }

  private carries(held: string, wanted: string): boolean {
    const kept = this.router.parseUrl(held).queryParams;
    return Object.entries(this.router.parseUrl(wanted).queryParams).every(
      ([key, value]) => kept[key] === value,
    );
  }

  private widens(held: string, entry: MenuTarget): boolean {
    const switcher = sectionOf(this.boot.menu(), entry.func)?.switcher ?? null;
    const narrow = switcher?.narrow ?? null;
    if (switcher === null || narrow === null) {
      return false;
    }
    const wanted = this.router.parseUrl(entry.url).queryParams;
    return (
      Object.hasOwn(wanted, switcher.param) &&
      !Object.hasOwn(wanted, narrow.param) &&
      Object.hasOwn(this.router.parseUrl(held).queryParams, narrow.param)
    );
  }

  private outgrows(held: string, entry: MenuTarget): boolean {
    const children = sectionOf(this.boot.menu(), entry.func)?.children ?? [];
    const kept = this.router.parseUrl(held).queryParams;
    const wanted = this.router.parseUrl(entry.url).queryParams;
    return growingItems(children).some(
      ({ growth }) => Object.hasOwn(kept, growth.param) && !Object.hasOwn(wanted, growth.param),
    );
  }

  private itemOf(func: string): SectionEntry | null {
    const menu = this.boot.menu();
    const section = sectionOf(menu, func);
    if (section === null) {
      return menu.flatMap((group) => group.items).find((item) => item.func === func) ?? null;
    }
    return sectionEntry(section, func);
  }

  private rehomed(tab: WorkspaceTab): WorkspaceTab {
    const func = tab.data.func;
    const section = func === null ? null : sectionOf(this.boot.menu(), func);
    if (
      func === null ||
      section?.own_menu !== true ||
      tab.id.split('?')[0] !== `/${section.path}`
    ) {
      return tab;
    }
    try {
      return {
        ...tab,
        id: this.numbered(sectionHome(section, func), this.tabNumberOf(tab.id)),
        label: sectionEntry(section, func).label,
        data: { ...tab.data, provisional: undefined },
      };
    } catch {
      return tab;
    }
  }

  private underEntry(tab: WorkspaceTab): WorkspaceTab {
    const { func, failed } = tab.data;
    const item = func === null || failed === true ? null : this.itemOf(func);
    return item === null || !this.isSectionTab(tab)
      ? tab
      : { ...tab, label: item.label, data: { ...tab.data, provisional: undefined } };
  }

  private namesItself(tab: PhxTab): boolean {
    const func = dataOf(tab)?.func ?? null;
    return func !== null && this.itemOf(func)?.label === tab.label;
  }

  private labelOf(func: string): string {
    const item = this.itemOf(func);
    return item === null ? func : this.i18n.t(item.label);
  }

  private iconOf(func: string | null): PhxIconName | null {
    const icon = func === null ? null : this.itemOf(func)?.icon;
    return isIconName(icon) ? icon : null;
  }

  private dressed(tabs: readonly WorkspaceTab[]): WorkspaceTab[] {
    return tabs.map((tab) => {
      const bare = { ...tab };
      delete bare.icon;
      if (previousInBlock(tabs, tab.id) !== null) {
        return bare;
      }
      const icon = tab.id === HOME_TAB_ID ? HOME_ICON : this.iconOf(tab.data.func);
      return icon === null ? bare : { ...bare, icon };
    });
  }

  private prune(): void {
    const ids = new Set(this.tabs.tabs().map((tab) => tab.id));
    this.kept.retain(ids);
    this.lists.update((lists) =>
      Object.fromEntries(Object.entries(lists).filter(([key]) => ids.has(tabOfListKey(key)))),
    );
  }

  private hydrate(key: string | null): void {
    if (key === this.loaded) {
      return;
    }
    this.flush();
    if (this.loaded !== null) {
      this.stale = this.kept.current();
      this.kept.clear();
      this.closingQuestion?.cancel();
      this.routeQuestion?.ref.cancel();
    }
    this.loaded = key;
    this.areas.forget();
    const state = renamedState(key === null ? emptyState() : readState(key), (tab) =>
      this.rehomed(tab),
    );
    this.tabs.closed.set(state.closed ?? []);
    const restored = state.tabs.map((tab) => this.underEntry(tab));
    this.tabs.tabs.set(this.dressed(restored));
    this.tabs.activeId.set(null);
    this.lists.set(state.lists);
    this.arrive(this.router.url, null);
    this.repair(restored);
    this.translateKeyLabels();
  }

  private speak(): void {
    this.translateKeyLabels();
    const funcs = [...this.untitled];
    this.untitled.clear();
    for (const func of funcs) {
      this.askTitle(func);
    }
  }

  private translateKeyLabels(): void {
    for (const tab of this.tabs.tabs()) {
      const key =
        tab.id === HOME_TAB_ID
          ? HOME_TITLE_KEY
          : dataOf(tab)?.provisional === 'title' || this.namesItself(tab)
            ? tab.label
            : null;
      if (key !== null && this.i18n.has(key)) {
        this.tabs.update(tab.id, { label: this.i18n.t(key) });
      }
    }
  }

  private repair(restored: readonly WorkspaceTab[]): void {
    const unnamed = restored.flatMap(({ label, data }) =>
      data.func !== null && isUnnamed(label, data) ? [data.func] : [],
    );
    for (const func of new Set(unnamed)) {
      if (this.boot.views().includes(func)) {
        this.nameTabs(func, null);
      } else {
        this.askTitle(func);
      }
    }
  }

  private persist(): void {
    if (this.pending) {
      return;
    }
    this.pending = true;
    queueMicrotask(() => this.flush());
  }

  private flush(): void {
    if (!this.pending) {
      return;
    }
    this.pending = false;
    this.write();
  }

  private write(): void {
    const key = this.loaded;
    if (key === null) {
      return;
    }
    const closed = this.tabs.closed().filter(isClosedEntry);
    const state: WorkspaceState = {
      v: WORKSPACE_VERSION,
      tabs: this.tabs.tabs().filter(isWorkspaceTab),
      active: this.tabs.activeId(),
      lists: this.lists(),
      ...(closed.length === 0 ? {} : { closed }),
    };
    attempt(() => localStorage.setItem(key, JSON.stringify(state)));
  }
}

function isAbandoned(event: RouterEvent): event is AbandonedEvent {
  return (
    event instanceof NavigationCancel ||
    event instanceof NavigationError ||
    event instanceof NavigationSkipped
  );
}

function isSuperseded(event: RouterEvent): boolean {
  return (
    event instanceof NavigationCancel &&
    event.code === NavigationCancellationCode.SupersededByNewNavigation
  );
}

function isContinued(event: RouterEvent): boolean {
  return (
    event instanceof NavigationCancel &&
    (event.code === NavigationCancellationCode.Redirect ||
      event.code === NavigationCancellationCode.SupersededByNewNavigation)
  );
}
