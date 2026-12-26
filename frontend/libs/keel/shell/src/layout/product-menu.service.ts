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
import { isIconName } from '@globalart/keel/forms';
import type { BootMenuItem, BootSwitcher, Choice } from '@globalart/keel/meta';
import { AT_PARAM, describeError } from '@globalart/keel/renderer';
import { PhxTabsService } from '@globalart/phoenix-ui';
import { blockOf } from '../workspace/blocks';
import { KeelKeptScreens } from '../workspace/reuse';
import { isTabData } from '../workspace/state';
import { KeelWorkspace } from '../workspace/workspace';
import { KeelProductChoices } from './product-choices';
import { KeelProductTabs, type TabNarrow } from './product-tabs';
import { NARROW_DEFAULT, parseNarrow, type NarrowView } from './product-narrow';
import {
  MEMORY_VERSION,
  branchOf,
  destinationOf,
  firstKnown,
  funcUrl,
  highlightedFunc,
  ownSectionOf,
  parseMemory,
  pickValue,
  productEntries,
  rememberedNarrow,
  rememberedValue,
  settledValue,
  shownSection,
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
import { itemLeaves, leavesOf, type MenuEntry } from './sidebar';

export const MENU_STORAGE_PREFIX = 'keel.menu.v1.';

const PANEL_PARAMS: readonly string[] = ['selected', AT_PARAM];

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

function isSettled(event: RouterEvent): boolean {
  return (
    event instanceof NavigationEnd ||
    event instanceof NavigationCancel ||
    event instanceof NavigationError ||
    event instanceof NavigationSkipped
  );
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
  private readonly kept = inject(KeelKeptScreens);
  private readonly choices = inject(KeelProductChoices);
  private readonly shownByTab = inject(KeelProductTabs);
  private readonly general = signal(false);
  private readonly label: LabelWith = (key, params) => this.i18n.t(key, params);
  private readonly settled = signal(0);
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
  private readonly trail = computed(() => {
    const active = this.tabs.activeId();
    if (active === null) {
      return [];
    }
    const block = blockOf(this.tabs.tabs(), active);
    return block
      .slice(0, block.findIndex((tab) => tab.id === active) + 1)
      .reverse()
      .flatMap((tab) => (isTabData(tab.data) && tab.data.func !== null ? [tab.data.func] : []));
  });
  private readonly section = computed(() => shownSection(this.boot.menu(), this.trail()));
  private readonly path = computed(() => this.section()?.path ?? null);
  private readonly switcher = computed(() => this.section()?.switcher ?? null);
  private readonly highlighted = computed(() => {
    const section = this.section();
    return section === null ? null : highlightedFunc(section, this.trail());
  });
  private readonly currentBranch = computed(() => {
    const section = this.section();
    const func = this.highlighted();
    return section === null || func === null ? null : (branchOf(section, func)?.path ?? null);
  });
  private readonly openedBranch = linkedSignal(() => {
    this.highlighted();
    return this.currentBranch();
  });
  private readonly list = computed(() => {
    const switcher = this.switcher();
    return switcher === null ? null : this.choices.of(switcher.func);
  });
  private readonly address = computed(() => {
    const switcher = this.switcher();
    const data: unknown = this.tabs.activeTab()?.data;
    return switcher === null || !isTabData(data) ? null : this.paramIn(data.url, switcher.param);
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
    const candidates = [this.inherited(), this.had(), rememberedValue(this.memory(), path)];
    return pickValue(this.address(), firstKnown(candidates, list), list);
  });
  private readonly chosen = computed(
    () => this.list()?.choices.find((choice) => choice.value === this.value()) ?? null,
  );
  private readonly narrowing = computed(() => this.switcher()?.narrow ?? null);
  private readonly narrowedFuncs = computed(
    () =>
      new Set(
        itemLeaves(this.section()?.children ?? [])
          .filter((leaf) => leaf.narrowed === true)
          .map((leaf) => leaf.func),
      ),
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
    const held = active === null ? null : this.shownByTab.narrowOf(active);
    return held !== null && held.section === this.path() && held.chosen === this.value()
      ? held.value
      : null;
  });
  private readonly narrowValue = computed(() => {
    const path = this.path();
    const chosen = this.value();
    if (path === null || chosen === null || this.narrowing() === null) {
      return null;
    }
    return (
      this.narrowAddress() ??
      this.narrowHad() ??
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

  readonly shownOnly = computed(() =>
    this.value() === null ? NARROW_DEFAULT : (this.narrowAddress() ?? NARROW_DEFAULT),
  );

  readonly view = computed((): ProductView | null => {
    const section = this.section();
    if (section === null || this.general()) {
      return null;
    }
    return {
      path: section.path,
      name: this.label(section.label),
      icon: isIconName(section.icon) ? section.icon : null,
      highlighted: this.highlighted(),
      blocks: splitAtDividers(
        this.entriesOf(section, this.value(), this.chosen(), this.narrowValue()),
      ),
      switcher: this.switcherView(),
    };
  });

  constructor() {
    this.router.events.pipe(takeUntilDestroyed()).subscribe((event) => {
      if (event instanceof NavigationStart) {
        this.turn += 1;
        this.popped = event.navigationTrigger === 'popstate';
      } else if (event instanceof NavigationEnd) {
        this.general.set(false);
        if (this.popped) {
          this.takeAddress();
        }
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
      if (path !== null && active !== null && value !== null && known) {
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

  showGeneral(): void {
    this.turn += 1;
    this.general.set(true);
  }

  showProduct(): void {
    this.turn += 1;
    this.general.set(false);
  }

  openSection(entry: MenuEntry, newTab: boolean): Promise<boolean> {
    const section = ownSectionOf(this.boot.menu(), entry.func);
    if (section === null) {
      this.turn += 1;
      return this.openEntry(entry, newTab);
    }
    this.showProduct();
    if (!newTab && this.path() === section.path) {
      return Promise.resolve(true);
    }
    const left = newTab ? null : this.workspace.latestTab(entry);
    if (left !== null) {
      return this.workspace.activate(left);
    }
    const switcher = section.switcher ?? null;
    return switcher === null
      ? this.openEntry(entry, newTab)
      : this.openScoped(section, switcher, entry, newTab);
  }

  choose(value: string): void {
    const section = this.section();
    const path = this.path();
    if (section === null || path === null) {
      return;
    }
    const onAll = this.highlighted() === null && this.trail()[0] === section.switcher?.all?.func;
    if (value === this.value() && !onAll) {
      return;
    }
    this.showProduct();
    this.write((memory) => withValue(memory, path, value));
    const narrow = rememberedNarrow(this.memory(), path, value) ?? NARROW_DEFAULT;
    const active = this.tabs.activeId();
    if (active !== null) {
      this.keep(active, path, value);
      this.keepBlockNarrow({ section: path, chosen: value, value: narrow });
    }
    const chosen = this.list()?.choices.find((choice) => choice.value === value) ?? null;
    const target = destinationOf(
      this.entriesOf(section, value, chosen, narrow),
      this.highlighted(),
    );
    if (target !== null) {
      void this.workspace.openFromMenu(this.workspace.address(target.url), true);
    }
  }

  narrowTo(wanted: string): void {
    const path = this.path();
    const chosen = this.value();
    const narrow = this.narrowing();
    if (path === null || chosen === null || narrow === null) {
      return;
    }
    const value = parseNarrow(wanted) ?? NARROW_DEFAULT;
    const closing = value !== this.narrowValue() && this.kept.current()?.holdsPanel() === true;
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
    this.showProduct();
    const menu = this.boot.menu();
    const url = this.workspace.address(link.url);
    if (link.kind !== 'all' && this.trail().some((func) => ownSectionOf(menu, func) !== null)) {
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

  private async openScoped(
    section: BootMenuItem,
    switcher: BootSwitcher,
    entry: MenuEntry,
    newTab: boolean,
  ): Promise<boolean> {
    const turn = this.turn;
    const remembered = rememberedValue(this.memory(), section.path);
    const held = this.choices.of(switcher.func);
    let list = held?.failure === null ? held : null;
    if (list === null && remembered === null) {
      list = await this.choices.first(switcher.func);
    }
    if (turn !== this.turn) {
      return false;
    }
    const value = pickValue(null, remembered, list);
    const fallback = switcher.all ?? switcher.create;
    if (value === null && fallback) {
      return this.openEntry({ ...entry, url: funcUrl(fallback.func) }, newTab);
    }
    const chosen = list?.choices.find((choice) => choice.value === value) ?? null;
    const narrow = value === null ? null : rememberedNarrow(this.memory(), section.path, value);
    const [first] = this.entriesOf(section, value, chosen, narrow).flatMap((item) =>
      leavesOf(item),
    );
    return this.openEntry(first ?? entry, newTab);
  }

  private openEntry(entry: MenuEntry, newTab: boolean): Promise<boolean> {
    return newTab ? this.workspace.openInNewTab(entry) : this.workspace.openFunc(entry);
  }

  private entriesOf(
    section: BootMenuItem,
    value: string | null,
    chosen: Choice | null,
    narrow: string | null,
  ): ProductEntry[] {
    const param = section.switcher?.param;
    const narrowed = section.switcher?.narrow?.param;
    return productEntries(
      section.children ?? [],
      this.label,
      chosen?.absent ?? [],
      param === undefined
        ? null
        : {
            param,
            value,
            narrow:
              narrowed === undefined ? null : { param: narrowed, value: narrow ?? NARROW_DEFAULT },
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

  private keepBlockNarrow(narrow: TabNarrow): void {
    const active = this.tabs.activeId();
    if (active === null) {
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
