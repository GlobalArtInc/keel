import {
  Injectable,
  computed,
  effect,
  inject,
  linkedSignal,
  signal,
  untracked,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  NavigationCancel,
  NavigationEnd,
  NavigationError,
  NavigationSkipped,
  NavigationStart,
  Router,
  type Event as RouterEvent,
} from '@angular/router';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import type { BootMenuGrowth, BootMenuItem, BootSwitcher, Choice } from '@globalart/keel/meta';
import { AT_PARAM, describeError } from '@globalart/keel/renderer';
import { PhxTabsService, type PhxIconName } from '@globalart/phoenix-ui';
import { HOME_URL } from '../guard';
import { blockOf } from '../workspace/blocks';
import { KeelKeptScreens } from '../workspace/reuse';
import { isTabData } from '../workspace/state';
import { KeelTabAreas } from '../workspace/tab-areas';
import { KeelWorkspace } from '../workspace/workspace';
import type { AreaLink, MenuHit } from './area-view';
import { areaItems, branchIn, highlightedIn, type MenuArea } from './areas';
import { hitSources, searchHits, type HitSource } from './menu-search';
import { KeelProductChoices } from './product-choices';
import { KeelProductTabs, type TabNarrow } from './product-tabs';
import { NARROW_DEFAULT, parseNarrow, type NarrowView } from './product-narrow';
import {
  MEMORY_VERSION,
  destinationOf,
  firstKnown,
  funcUrl,
  groupPath,
  grownKey,
  opensFunc,
  ownSectionOf,
  parseMemory,
  pickValue,
  productEntries,
  rememberedNarrow,
  rememberedValue,
  settledValue,
  splitAtDividers,
  switcherLinks,
  withNarrow,
  withValue,
  type ChoiceList,
  type LabelWith,
  type NarrowScope,
  type ProductEntry,
  type ProductMemory,
  type ProductView,
  type StoredMemory,
  type SwitcherLink,
  type SwitcherView,
} from './product-menu';
import { growingItems, itemLeaves, leavesOf, type GrowingItem } from './sidebar';

export const MENU_STORAGE_PREFIX = 'keel.menu.v1.';

const PANEL_PARAMS: readonly string[] = ['selected', AT_PARAM];
const ALL_ICON: PhxIconName = 'list-tree';

interface ScreenParams {
  url: string;
  param: string;
  value: string | null;
  narrow: NarrowScope | null;
}

interface TabValue {
  section: string;
  value: string;
}

interface Visit {
  func: string;
  url: string;
}

interface ScreenMark {
  func: string;
  branch: GrowingItem | null;
  value: string | null;
}

interface AreaScope {
  value: string | null;
  chosen: Choice | null;
  narrow: string | null;
}

interface ShownSource {
  areas: MenuArea[];
  trail: string[];
  arrivals: number;
  own: MenuArea | null;
  home: string | null;
}

interface NarrowShown {
  aside: boolean;
  value: string;
}

function isSettled(event: RouterEvent): boolean {
  return (
    event instanceof NavigationEnd ||
    event instanceof NavigationCancel ||
    event instanceof NavigationError ||
    event instanceof NavigationSkipped
  );
}

function choiceIn(list: ChoiceList | null, value: string | null): Choice | null {
  return list?.choices.find((choice) => choice.value === value) ?? null;
}

function sameFuncs(first: readonly string[], second: readonly string[]): boolean {
  return first.length === second.length && first.every((func, index) => func === second[index]);
}

function isArrival(event: RouterEvent): boolean {
  return event instanceof NavigationEnd || event instanceof NavigationSkipped;
}

function readMemory(key: string | null): ProductMemory | null {
  if (key === null) {
    return null;
  }
  try {
    return parseMemory(localStorage.getItem(key));
  } catch {
    return null;
  }
}

function writeMemory(key: string, sections: ProductMemory): void {
  const stored: StoredMemory = { v: MEMORY_VERSION, sections };
  try {
    localStorage.setItem(key, JSON.stringify(stored));
  } catch {
    return;
  }
}

@Injectable()
export class KeelProductMenu {
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly tabs = inject(PhxTabsService);
  private readonly workspace = inject(KeelWorkspace);
  private readonly tabAreas = inject(KeelTabAreas);
  private readonly kept = inject(KeelKeptScreens);
  private readonly choices = inject(KeelProductChoices);
  private readonly shownByTab = inject(KeelProductTabs);
  private readonly label: LabelWith = (key, params) => this.i18n.t(key, params);
  private readonly settled = signal(0);
  private readonly arrivals = signal(0);
  private readonly completed = new Set<string>();
  private turn = 0;
  private popped = false;

  private readonly storageKey = computed(() => {
    const principal = this.boot.principal();
    return principal === null ? null : `${MENU_STORAGE_PREFIX}${principal.id}`;
  });
  private readonly memory = linkedSignal(() => readMemory(this.storageKey()) ?? {});
  private readonly tabValues = linkedSignal<string | null, ReadonlyMap<string, TabValue>>({
    source: this.storageKey,
    computation: () => new Map(),
  });
  readonly areas = this.tabAreas.areas;
  private readonly visited = computed((): Visit[] => {
    const active = this.tabs.activeId();
    return active === null ? [] : this.visitsOf(active);
  });
  private readonly trail = computed(() => this.visited().map((visit) => visit.func), {
    equal: sameFuncs,
  });
  private readonly ownArea = computed(() => {
    const active = this.tabs.activeId();
    const own = active === null ? null : this.tabAreas.of(active);
    return this.areas().find((area) => area.id === own) ?? null;
  });
  private readonly area = linkedSignal<ShownSource, MenuArea | null>({
    source: () => ({
      areas: this.areas(),
      trail: this.trail(),
      arrivals: this.arrivals(),
      own: this.ownArea(),
      home: this.tabAreas.shown(),
    }),
    computation: ({ areas, trail, arrivals, own, home }, previous) => {
      const before = previous?.source;
      const kept = areas.find((area) => area.id === previous?.value?.id);
      const picked =
        before?.trail === trail &&
        before.arrivals === arrivals &&
        before.home === home &&
        before.own?.id !== previous?.value?.id;
      const shown = areas.find((area) => area.id === home);
      return (picked ? kept : undefined) ?? own ?? shown ?? kept ?? areas[0] ?? null;
    },
  });
  private readonly shownId = computed(() => this.area()?.id ?? null);
  private readonly belongs = computed(() => this.ownArea()?.id === this.shownId());
  private readonly aside = computed(() => this.ownArea() !== null && !this.belongs());
  private readonly section = computed(() => this.area()?.section ?? null);
  private readonly path = computed(() => this.section()?.path ?? null);
  private readonly switcher = computed(() => this.section()?.switcher ?? null);
  private readonly screen = computed((): ScreenMark | null => {
    const area = this.area();
    if (area === null || !this.belongs()) {
      return null;
    }
    const branches = growingItems(areaItems(area));
    const all = area.section?.switcher?.all?.func;
    for (const { func, url } of this.visited()) {
      const general = branches.find((item) => item.growth.to === func);
      if (general !== undefined) {
        return { func, branch: general, value: this.paramIn(url, general.growth.param) };
      }
      if (highlightedIn(area, [func]) !== null) {
        const branch =
          branches.find((item) => this.paramIn(url, item.growth.param) !== null) ?? null;
        const value = branch === null ? null : this.paramIn(url, branch.growth.param);
        return { func, branch, value };
      }
      if (func === all) {
        return null;
      }
    }
    return null;
  });
  private readonly screenKey = computed(() => {
    const screen = this.screen();
    if (screen === null) {
      return null;
    }
    return screen.value === null ? screen.func : grownKey(screen.func, screen.value);
  });
  private readonly list = computed(() => {
    const switcher = this.switcher();
    return switcher === null ? null : this.choices.of(switcher.func);
  });
  private readonly address = computed(() => {
    const switcher = this.switcher();
    const data: unknown = this.tabs.activeTab()?.data;
    return switcher === null || !this.belongs() || !isTabData(data)
      ? null
      : this.paramIn(data.url, switcher.param);
  });
  private readonly inherited = computed(() => {
    const switcher = this.switcher();
    const active = this.tabs.activeId();
    if (switcher === null || active === null) {
      return null;
    }
    const block = blockOf(this.tabs.tabs(), active);
    const [nearest] = block
      .slice(
        0,
        block.findIndex((tab) => tab.id === active),
      )
      .reverse()
      .flatMap((tab) => {
        const value = isTabData(tab.data) ? this.paramIn(tab.data.url, switcher.param) : null;
        return value === null ? [] : [value];
      });
    return nearest ?? null;
  });
  private readonly had = computed(() => {
    const active = this.tabs.activeId();
    const held = active === null ? undefined : this.tabValues().get(active);
    return held !== undefined && held.section === this.path() ? held.value : null;
  });
  private readonly value = computed(() => {
    const path = this.path();
    if (path === null || this.switcher() === null) {
      return null;
    }
    const list = this.list();
    const held = this.belongs() ? [this.inherited(), this.had()] : [];
    const candidates = [...held, rememberedValue(this.memory(), path)];
    return pickValue(this.address(), firstKnown(candidates, list), list);
  });
  private readonly chosen = computed(() => choiceIn(this.list(), this.value()));
  private readonly grownList = computed((): ChoiceList | null => {
    const growth = this.screen()?.branch?.growth;
    const switcher = this.switcher();
    const value = this.value();
    return growth === undefined || switcher === null || value === null
      ? null
      : this.choices.of(growth.func, { [switcher.param]: value });
  });
  private readonly grownChoice = computed((): Choice | null => {
    const screen = this.screen();
    if (screen === null || screen.branch === null) {
      return null;
    }
    const choice = choiceIn(this.grownList(), screen.value);
    return choice !== null && opensFunc(choice, screen.branch.growth) === screen.func
      ? choice
      : null;
  });
  private readonly awaited = computed(() => {
    const screen = this.screen();
    if (screen === null || screen.branch === null || screen.value === null) {
      return false;
    }
    return this.switcher() !== null && this.value() !== null && this.grownList() === null;
  });
  private readonly currentBranch = computed(() => {
    const area = this.area();
    const screen = this.screen();
    if (area === null || screen === null) {
      return null;
    }
    const { func, branch } = screen;
    const grows = branch?.growth.to === func || this.grownChoice() !== null || this.awaited();
    if (branch !== null && grows) {
      return branch.path;
    }
    return branchIn(area, func)?.path ?? null;
  });
  private readonly openedBranch = linkedSignal(() => {
    this.shownId();
    this.screenKey();
    return this.currentBranch();
  });
  private readonly highlighted = computed((): string | null => {
    const screen = this.screen();
    if (screen === null || this.awaited()) {
      return null;
    }
    const choice = this.grownChoice();
    return choice === null ? this.unlisted(screen) : grownKey(screen.func, choice.value);
  });
  private readonly currentGroup = computed((): string | null => {
    const branch = this.screen()?.branch ?? null;
    const group = this.grownChoice()?.group ?? null;
    return branch === null || group === null ? null : groupPath(branch.path, group);
  });
  private readonly openedGroup = linkedSignal(() => {
    this.shownId();
    this.screenKey();
    this.openedBranch();
    return this.currentGroup();
  });
  private readonly openedGrowth = computed((): BootMenuGrowth | null => {
    const area = this.area();
    const opened = this.openedBranch();
    const branches = area === null ? [] : growingItems(areaItems(area));
    return branches.find((branch) => branch.path === opened)?.growth ?? null;
  });
  private readonly shownGrowth = computed(() => this.screen()?.branch?.growth ?? null);
  private readonly narrowing = computed(() => this.switcher()?.narrow ?? null);
  private readonly offMenuFuncs = computed(() => new Set(this.narrowing()?.also ?? []));
  private readonly narrowedFuncs = computed(
    () =>
      new Set([
        ...itemLeaves(this.section()?.children ?? [])
          .filter((leaf) => leaf.narrowed === true)
          .map((leaf) => leaf.func),
        ...growingItems(this.section()?.children ?? [])
          .filter((branch) => branch.growth.narrowed === true)
          .map((branch) => branch.growth.to),
        ...this.offMenuFuncs(),
      ]),
  );
  private readonly takesNarrow = computed(() => {
    const data: unknown = this.tabs.activeTab()?.data;
    return isTabData(data) && data.func !== null && this.narrowedFuncs().has(data.func);
  });
  private readonly narrowAddress = computed(() => {
    const narrow = this.narrowing();
    const data: unknown = this.tabs.activeTab()?.data;
    return narrow === null || !this.takesNarrow() || !isTabData(data)
      ? null
      : this.narrowIn(data.url, narrow.param);
  });
  private readonly narrowCarried = computed(() => {
    const active = this.tabs.activeId();
    const data: unknown = this.tabs.activeTab()?.data;
    if (active === null || !isTabData(data) || data.func === null) {
      return null;
    }
    if (!this.offMenuFuncs().has(data.func)) {
      return null;
    }
    const block = blockOf(this.tabs.tabs(), active);
    const [nearest] = block
      .slice(
        0,
        block.findIndex((tab) => tab.id === active),
      )
      .reverse()
      .flatMap((tab) => this.keptNarrow(tab.id) ?? []);
    return nearest ?? null;
  });
  private readonly narrowInherited = computed(() => {
    const narrow = this.narrowing();
    const switcher = this.switcher();
    const active = this.tabs.activeId();
    const chosen = this.value();
    if (narrow === null || switcher === null || active === null) {
      return null;
    }
    const block = blockOf(this.tabs.tabs(), active);
    const [nearest] = block
      .slice(
        0,
        block.findIndex((tab) => tab.id === active),
      )
      .reverse()
      .flatMap((tab) => {
        const data: unknown = tab.data;
        if (!isTabData(data) || data.func === null || !this.narrowedFuncs().has(data.func)) {
          return [];
        }
        const value =
          this.paramIn(data.url, switcher.param) === chosen
            ? this.narrowIn(data.url, narrow.param)
            : null;
        return value === null ? [] : [value];
      });
    return nearest ?? null;
  });
  private readonly narrowHad = computed(() => {
    const active = this.tabs.activeId();
    return active === null ? null : this.keptNarrow(active);
  });
  private readonly narrowValue = computed(() => {
    const path = this.path();
    const chosen = this.value();
    if (path === null || chosen === null || this.narrowing() === null) {
      return null;
    }
    if (!this.belongs()) {
      return rememberedNarrow(this.memory(), path, chosen) ?? NARROW_DEFAULT;
    }
    return (
      this.narrowAddress() ??
      this.narrowHad() ??
      this.narrowCarried() ??
      this.narrowInherited() ??
      rememberedNarrow(this.memory(), path, chosen) ??
      NARROW_DEFAULT
    );
  });
  private readonly screenParams = computed((): ScreenParams | null => {
    const section = this.section();
    const switcher = this.switcher();
    const list = this.list();
    const value = this.value();
    const data: unknown = this.tabs.activeTab()?.data;
    if (section === null || switcher === null || list === null || list.failure !== null) {
      return null;
    }
    if (value === null || !isTabData(data)) {
      return null;
    }
    const scoped = itemLeaves(section.children ?? []).some(
      (leaf) => leaf.scoped === true && leaf.func === data.func,
    );
    const narrowing = this.narrowing();
    const narrow =
      narrowing !== null && this.takesNarrow()
        ? { param: narrowing.param, value: this.narrowValue() ?? NARROW_DEFAULT }
        : null;
    return scoped || narrow !== null
      ? { url: data.url, param: switcher.param, value: scoped ? value : null, narrow }
      : null;
  });

  private readonly narrowedBy = computed(() =>
    this.value() === null ? NARROW_DEFAULT : (this.narrowAddress() ?? NARROW_DEFAULT),
  );
  readonly shownOnly = linkedSignal<NarrowShown, string>({
    source: () => ({ aside: this.aside(), value: this.narrowedBy() }),
    computation: ({ aside, value }, previous) =>
      aside ? (previous?.value ?? NARROW_DEFAULT) : value,
  });

  readonly view = computed((): ProductView | null => {
    const area = this.area();
    if (area === null) {
      return null;
    }
    const scope = this.scopeOf(area);
    return {
      id: area.id,
      name: this.label(area.label),
      icon: area.icon,
      highlighted: this.highlighted(),
      blocks: area.lists.flatMap((list) => splitAtDividers(this.entriesOf(list, area, scope))),
      switcher: this.switcherView(),
    };
  });

  readonly links = computed((): AreaLink[] => {
    const areas = this.areas();
    const shown = this.shownId();
    const own = this.ownArea()?.id ?? null;
    const onScreen = this.trail().length > 0;
    const platform = areas.findIndex((area) => area.platform);
    return areas.map((area, index) => ({
      id: area.id,
      label: this.label(area.label),
      icon: area.icon,
      url: this.leaves(area, this.scopeOf(area))[0]?.url ?? HOME_URL,
      badge: null,
      current: area.id === own,
      shown: onScreen && area.id === shown,
      divided: index > 0 && index === platform,
    }));
  });

  private readonly sources = computed((): HitSource[] => {
    const areas = this.areas();
    return areas.flatMap((area) => {
      const named = areas.length === 1 ? null : this.label(area.label);
      const entries = this.entriesOf(areaItems(area), area, this.scopeOf(area));
      const found = hitSources(area.id, named, entries);
      return [...found, ...this.allSources(area, named, found)];
    });
  });

  constructor() {
    this.router.events.pipe(takeUntilDestroyed()).subscribe((event) => {
      if (event instanceof NavigationStart) {
        this.turn += 1;
        this.popped = event.navigationTrigger === 'popstate';
      }
      if (isArrival(event)) {
        this.arrivals.update((count) => count + 1);
      }
      if (event instanceof NavigationEnd && this.popped) {
        this.takeAddress();
      }
      if (isSettled(event)) {
        this.settled.update((count) => count + 1);
      }
    });
    effect(() => {
      this.settled();
      const screen = this.screenParams();
      if (screen !== null) {
        untracked(() => this.complete(screen));
      }
    });
    effect(() => {
      const switcher = this.switcher();
      this.storageKey();
      if (switcher !== null) {
        untracked(() => void this.choices.first(switcher.func));
      }
    });
    effect(() => {
      const growth = this.openedGrowth();
      const value = this.value();
      this.storageKey();
      if (growth !== null) {
        untracked(() => this.grow(growth, value));
      }
    });
    effect(() => {
      const growth = this.shownGrowth();
      const value = this.value();
      this.storageKey();
      if (growth !== null) {
        untracked(() => this.grow(growth, value));
      }
    });
    effect(() => {
      const path = this.path();
      const address = this.address();
      const list = this.list();
      if (path !== null && this.switcher() !== null) {
        untracked(() => this.settle(path, address, list));
      }
    });
    effect(() => {
      const path = this.path();
      const active = this.tabs.activeId();
      const value = this.value();
      const known = this.address() !== null || this.list() !== null;
      const belongs = this.belongs();
      if (path !== null && active !== null && value !== null && known && belongs) {
        untracked(() => this.keep(active, path, value));
      }
    });
    effect(() => {
      this.settled();
      const path = this.path();
      const active = this.tabs.activeId();
      const chosen = this.value();
      const value = this.narrowValue();
      if (!this.takesNarrow() || this.router.getCurrentNavigation() !== null) {
        return;
      }
      if (path !== null && active !== null && chosen !== null && value !== null) {
        untracked(() => this.shownByTab.keepNarrow(active, { section: path, chosen, value }));
      }
    });
  }

  interrupt(): void {
    this.turn += 1;
  }

  showArea(id: string): void {
    const area = this.areas().find((item) => item.id === id);
    if (area !== undefined && this.shownId() !== id) {
      this.area.set(area);
    }
  }

  openArea(id: string, phone: boolean): boolean {
    this.interrupt();
    const area = this.areas().find((item) => item.id === id);
    if (area === undefined) {
      return false;
    }
    const only = this.soleEntry(area);
    if (phone) {
      if (only === null) {
        this.showArea(id);
        return false;
      }
      if (this.shownId() === id && this.belongs()) {
        return false;
      }
      void this.workspace.openFunc(only);
      return true;
    }
    const here = this.ownArea()?.id === id;
    if (only === null || here) {
      this.showArea(id);
    }
    if (here) {
      return false;
    }
    void this.enter(area);
    return only !== null;
  }

  find(query: string): MenuHit[] {
    return searchHits(query, this.sources());
  }

  prepareSearch(): void {
    for (const area of this.areas()) {
      const func = area.section?.switcher?.func;
      if (func !== undefined) {
        void this.choices.first(func);
      }
    }
    const shown = this.area();
    const value = this.value();
    for (const branch of shown === null ? [] : growingItems(areaItems(shown))) {
      this.grow(branch.growth, value);
    }
  }

  openHit(hit: MenuHit): Promise<boolean> {
    this.interrupt();
    const area = this.areas().find((item) => item.id === hit.area);
    if (area === undefined) {
      return Promise.resolve(false);
    }
    const switcher = area.section?.switcher ?? null;
    if (switcher === null) {
      return this.openLeaf(area, hit.key);
    }
    return switcher.all?.func === hit.func
      ? this.workspace.openFromMenu(this.workspace.address(hit.url))
      : this.openScoped(area, switcher, hit.key);
  }

  choose(value: string): void {
    const area = this.area();
    const path = this.path();
    if (area === null || path === null) {
      return;
    }
    const all = area.section?.switcher?.all?.func;
    const onAll = this.highlighted() === null && this.trail()[0] === all;
    if (value === this.value() && !onAll) {
      return;
    }
    const belongs = this.belongs();
    const screen = this.screen();
    const wanted =
      screen === null || screen.value === null
        ? this.highlighted()
        : grownKey(screen.func, screen.value);
    const fallback = screen === null ? null : this.unlisted(screen);
    this.interrupt();
    this.write((memory) => withValue(memory, path, value));
    const narrow = rememberedNarrow(this.memory(), path, value) ?? NARROW_DEFAULT;
    const active = this.tabs.activeId();
    if (active !== null && belongs) {
      this.keep(active, path, value);
      this.keepBlockNarrow({ section: path, chosen: value, value: narrow });
    }
    const chosen = choiceIn(this.list(), value);
    const target = destinationOf(
      this.entriesOf(areaItems(area), area, { value, chosen, narrow }),
      wanted,
      fallback,
    );
    if (target !== null) {
      void this.workspace.openFromMenu(this.workspace.address(target.url), belongs);
    }
  }

  showAll(): void {
    const own = this.ownArea();
    if (own !== null) {
      this.showArea(own.id);
    }
    this.narrowTo(NARROW_DEFAULT);
  }

  narrowTo(wanted: string): void {
    const path = this.path();
    const chosen = this.value();
    const narrow = this.narrowing();
    if (path === null || chosen === null || narrow === null) {
      return;
    }
    const value = parseNarrow(wanted) ?? NARROW_DEFAULT;
    const closing =
      this.belongs() && value !== this.narrowValue() && this.kept.current()?.holdsPanel() === true;
    this.turn += 1;
    const keep = (): void => {
      this.write((memory) => withNarrow(memory, path, chosen, value));
      this.keepBlockNarrow({ section: path, chosen, value });
    };
    const data: unknown = this.tabs.activeTab()?.data;
    const held = isTabData(data) ? data.url : null;
    const base = held !== null && closing ? this.withoutPanel(held) : held;
    const narrowed =
      base !== null && this.takesNarrow() ? this.withParam(base, narrow.param, value) : null;
    const url = narrowed ?? (closing ? base : null);
    if (closing && url !== null) {
      void this.workspace.amend(url).then((landed) => {
        if (landed) {
          keep();
        }
      });
      return;
    }
    keep();
    if (url !== null) {
      void this.workspace.amend(url);
    }
  }

  follow(link: SwitcherLink): void {
    this.interrupt();
    const menu = this.boot.menu();
    const url = this.workspace.address(link.url);
    const section = this.path();
    const inside = this.trail().some((func) => ownSectionOf(menu, func)?.path === section);
    if (link.kind !== 'all' && inside) {
      this.workspace.expectChild(this.workspace.activeId());
      void this.router.navigateByUrl(url);
    } else {
      void this.workspace.openFromMenu(url);
    }
  }

  reload(): void {
    const switcher = this.switcher();
    if (switcher !== null) {
      void this.choices.read(switcher.func);
    }
  }

  isOpen(branch: ProductEntry): boolean {
    return this.openedBranch() === branch.path;
  }

  setOpen(branch: ProductEntry, open: boolean): void {
    if (open) {
      this.openedBranch.set(branch.path);
    } else if (this.isOpen(branch)) {
      this.openedBranch.set(null);
    }
  }

  isGroupOpen(group: ProductEntry): boolean {
    return this.openedGroup() === group.path;
  }

  setGroupOpen(group: ProductEntry, open: boolean): void {
    if (open) {
      this.openedGroup.set(group.path);
    } else if (this.isGroupOpen(group)) {
      this.openedGroup.set(null);
    }
  }

  private unlisted({ func, branch }: ScreenMark): string | null {
    return branch?.growth.to === func ? (itemLeaves(branch.children ?? [])[0]?.func ?? null) : func;
  }

  private grow(growth: BootMenuGrowth, value: string | null): void {
    const switcher = this.switcher();
    if (switcher !== null && value !== null) {
      this.choices.renew(growth.func, { [switcher.param]: value });
    }
  }

  private async openScoped(
    area: MenuArea,
    switcher: BootSwitcher,
    target: string | null,
  ): Promise<boolean> {
    const turn = this.turn;
    if (this.scopeOf(area).value === null) {
      await this.choices.first(switcher.func);
    }
    if (turn !== this.turn) {
      return false;
    }
    const fallback = switcher.all ?? switcher.create;
    if (this.scopeOf(area).value === null && fallback) {
      return this.workspace.openFromMenu(this.workspace.address(funcUrl(fallback.func)));
    }
    return this.openLeaf(area, target);
  }

  private enter(area: MenuArea): Promise<boolean> {
    const last = this.tabAreas.latest(area.id);
    if (last !== null) {
      return this.workspace.activate(last);
    }
    const switcher = area.section?.switcher ?? null;
    return switcher === null ? this.openLeaf(area, null) : this.openScoped(area, switcher, null);
  }

  private openLeaf(area: MenuArea, key: string | null): Promise<boolean> {
    const leaves = this.leaves(area, this.scopeOf(area));
    const entry = leaves.find((leaf) => leaf.key === key) ?? leaves[0];
    return entry === undefined ? Promise.resolve(false) : this.workspace.openFunc(entry);
  }

  private soleEntry(area: MenuArea): ProductEntry | null {
    if ((area.section?.switcher ?? null) !== null) {
      return null;
    }
    const [only, ...rest] = this.entriesOf(areaItems(area), area, this.scopeOf(area));
    if (only === undefined || rest.length > 0) {
      return null;
    }
    return only.tabs.length === 0 && !only.growing ? only : null;
  }

  private visitsOf(id: string): Visit[] {
    const block = blockOf(this.tabs.tabs(), id);
    return block
      .slice(0, block.findIndex((tab) => tab.id === id) + 1)
      .reverse()
      .flatMap((tab) =>
        isTabData(tab.data) && tab.data.func !== null
          ? [{ func: tab.data.func, url: tab.data.url }]
          : [],
      );
  }

  private scopeOf(area: MenuArea): AreaScope {
    if (area.id === this.shownId()) {
      return { value: this.value(), chosen: this.chosen(), narrow: this.narrowValue() };
    }
    const section = area.section;
    const func = section?.switcher?.func;
    if (section === null || func === undefined) {
      return { value: null, chosen: null, narrow: null };
    }
    const list = this.choices.of(func);
    const value = pickValue(null, rememberedValue(this.memory(), section.path), list);
    return {
      value,
      chosen: choiceIn(list, value),
      narrow: value === null ? null : rememberedNarrow(this.memory(), section.path, value),
    };
  }

  private leaves(area: MenuArea, scope: AreaScope): ProductEntry[] {
    return this.entriesOf(areaItems(area), area, scope).flatMap((entry) => leavesOf(entry));
  }

  private allSources(
    area: MenuArea,
    place: string | null,
    taken: readonly HitSource[],
  ): HitSource[] {
    const all = area.section?.switcher?.all;
    if (!all || taken.some((source) => source.func === all.func)) {
      return [];
    }
    return [
      {
        area: area.id,
        key: all.func,
        func: all.func,
        url: funcUrl(all.func),
        icon: ALL_ICON,
        label: this.label(all.label),
        place: place ?? '',
      },
    ];
  }

  private entriesOf(
    items: readonly BootMenuItem[],
    area: MenuArea,
    { value, chosen, narrow }: AreaScope,
  ): ProductEntry[] {
    const switcher = area.section?.switcher ?? null;
    const narrowed = switcher?.narrow?.param;
    return productEntries(
      items,
      this.label,
      chosen?.absent ?? [],
      switcher === null
        ? null
        : {
            param: switcher.param,
            value,
            narrow:
              narrowed === undefined ? null : { param: narrowed, value: narrow ?? NARROW_DEFAULT },
          },
      {
        list: (growth) =>
          switcher === null || value === null
            ? null
            : this.choices.of(growth.func, { [switcher.param]: value }),
        rows: itemLeaves(areaItems(area)),
      },
    );
  }

  private switcherView(): SwitcherView | null {
    const switcher = this.switcher();
    if (switcher === null) {
      return null;
    }
    const list = this.list();
    const chosen = this.chosen();
    const failure = list?.failure ?? null;
    return {
      label: this.label(switcher.label),
      value: this.value(),
      chosen,
      choices: list?.choices ?? [],
      links: switcherLinks(switcher, chosen, this.label),
      failure: failure === null ? null : describeError(this.i18n, failure),
      empty: list !== null && list.complete && list.choices.length === 0,
      narrow: this.narrowView(switcher),
    };
  }

  private narrowView(switcher: BootSwitcher): NarrowView | null {
    const narrow = switcher.narrow ?? null;
    const scopeValue = this.value();
    const value = this.narrowValue();
    if (narrow === null || scopeValue === null || value === null) {
      return null;
    }
    return {
      label: this.label(narrow.label),
      func: narrow.func,
      scopeParam: switcher.param,
      scopeValue,
      value,
      dimmed: !this.takesNarrow(),
    };
  }

  private complete({ url, param, value, narrow }: ScreenParams): void {
    if (this.router.getCurrentNavigation() !== null || url !== this.router.url) {
      return;
    }
    const scoped =
      value === null || this.paramIn(url, param) !== null
        ? null
        : this.withParam(url, param, value);
    const next =
      narrow === null
        ? scoped
        : (this.withParam(scoped ?? url, narrow.param, narrow.value) ?? scoped);
    if (next === null) {
      this.completed.clear();
      return;
    }
    if (this.completed.has(url)) {
      return;
    }
    this.completed.add(url);
    void this.workspace.amend(next);
  }

  private withParam(url: string, param: string, value: string): string | null {
    const tree = this.router.parseUrl(url);
    const held: unknown = tree.queryParams[param];
    const wanted = value === NARROW_DEFAULT ? undefined : value;
    if (held === wanted) {
      return null;
    }
    const query = Object.entries(tree.queryParams).filter(([key]) => key !== param);
    tree.queryParams = Object.fromEntries(
      wanted === undefined ? query : [...query, [param, wanted]],
    );
    return this.router.serializeUrl(tree);
  }

  private withoutPanel(url: string): string {
    const tree = this.router.parseUrl(url);
    tree.queryParams = Object.fromEntries(
      Object.entries(tree.queryParams).filter(([key]) => !PANEL_PARAMS.includes(key)),
    );
    tree.fragment = null;
    return this.router.serializeUrl(tree);
  }

  private keep(tab: string, section: string, value: string): void {
    const held = this.tabValues().get(tab);
    if (held?.section === section && held.value === value) {
      return;
    }
    const open = new Set(this.tabs.tabs().map((item) => item.id));
    const kept = new Map([...this.tabValues()].filter(([id]) => open.has(id)));
    this.tabValues.set(kept.set(tab, { section, value }));
  }

  private keptNarrow(tab: string): string | null {
    const held = this.shownByTab.narrowOf(tab);
    return held !== null && held.section === this.path() && held.chosen === this.value()
      ? held.value
      : null;
  }

  private keepBlockNarrow(narrow: TabNarrow): void {
    const active = this.tabs.activeId();
    if (active === null || !this.belongs()) {
      return;
    }
    for (const tab of blockOf(this.tabs.tabs(), active)) {
      this.shownByTab.keepNarrow(tab.id, narrow);
    }
  }

  private takeAddress(): void {
    const section = this.path();
    const active = this.tabs.activeId();
    const chosen = this.value();
    if (section === null || active === null || chosen === null || !this.takesNarrow()) {
      return;
    }
    const value = this.narrowAddress() ?? NARROW_DEFAULT;
    this.shownByTab.keepNarrow(active, { section, chosen, value });
  }

  private settle(path: string, address: string | null, list: ChoiceList | null): void {
    const held = rememberedValue(this.memory(), path);
    const next = settledValue(address, held, list);
    if (next !== held) {
      this.write((memory) =>
        withValue(memory, path, settledValue(address, rememberedValue(memory, path), list)),
      );
    }
  }

  private write(change: (memory: ProductMemory) => ProductMemory): void {
    const key = this.storageKey();
    const next = change(readMemory(key) ?? this.memory());
    this.memory.set(next);
    if (key !== null) {
      writeMemory(key, next);
    }
  }

  private paramIn(url: string, param: string): string | null {
    const value: unknown = this.router.parseUrl(url).queryParams[param];
    return typeof value === 'string' && value !== '' ? value : null;
  }

  private narrowIn(url: string, param: string): string | null {
    return parseNarrow(this.router.parseUrl(url).queryParams[param]);
  }
}
