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
import { describeError } from '@globalart/keel/renderer';
import { PhxTabsService } from '@globalart/phoenix-ui';
import { blockOf } from '../workspace/blocks';
import { isTabData } from '../workspace/state';
import { KeelWorkspace } from '../workspace/workspace';
import { KeelProductChoices } from './product-choices';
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
  rememberedBranch,
  rememberedValue,
  settledValue,
  shownSection,
  splitAtDividers,
  switcherLinks,
  withBranch,
  withValue,
  type ChoiceList,
  type LabelWith,
  type ProductEntry,
  type ProductMemory,
  type ProductView,
  type StoredMemory,
  type SwitcherLink,
  type SwitcherView,
} from './product-menu';
import { itemLeaves, leavesOf, type MenuEntry } from './sidebar';

export const MENU_STORAGE_PREFIX = 'keel.menu.v1.';

interface ScopedScreen {
  url: string;
  param: string;
  value: string;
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
  private readonly choices = inject(KeelProductChoices);
  private readonly general = signal(false);
  private readonly label: LabelWith = (key, params) => this.i18n.t(key, params);
  private readonly settled = signal(0);
  private readonly completed = new Set<string>();
  private turn = 0;

  private readonly storageKey = computed(() => {
    const principal = this.boot.principal();
    return principal === null ? null : `${MENU_STORAGE_PREFIX}${principal.id}`;
  });
  private readonly memory = linkedSignal(() => readMemory(this.storageKey()) ?? {});
  private readonly tabValues = linkedSignal<string | null, ReadonlyMap<string, TabValue>>({
    source: this.storageKey,
    computation: () => new Map(),
  });
  private readonly branches = linkedSignal<string | null, ReadonlyMap<string, boolean>>({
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
  private readonly scopedScreen = computed((): ScopedScreen | null => {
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
    return scoped ? { url: data.url, param: switcher.param, value } : null;
  });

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
      blocks: splitAtDividers(this.entriesOf(section, this.value(), this.chosen())),
      switcher: this.switcherView(),
    };
  });

  constructor() {
    this.router.events.pipe(takeUntilDestroyed()).subscribe((event) => {
      if (event instanceof NavigationStart) {
        this.turn += 1;
      } else if (event instanceof NavigationEnd) {
        this.general.set(false);
      }
      if (isSettled(event)) {
        this.settled.update((count) => count + 1);
      }
    });
    effect(() => {
      this.settled();
      const screen = this.scopedScreen();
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
      const path = this.path();
      const highlighted = this.highlighted();
      if (path !== null && highlighted !== null) {
        untracked(() => this.reveal(highlighted));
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
    const active = this.tabs.activeId();
    if (active !== null) {
      this.keep(active, path, value);
    }
    const chosen = this.list()?.choices.find((choice) => choice.value === value) ?? null;
    const target = destinationOf(this.entriesOf(section, value, chosen), this.highlighted());
    if (target !== null) {
      void this.workspace.openFromMenu(this.workspace.address(target.url), true);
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
    const path = this.path();
    return (
      this.branches().get(branch.path) ??
      (path !== null && rememberedBranch(this.memory(), path, branch.path))
    );
  }

  setOpen(branch: ProductEntry, open: boolean): void {
    const path = this.path();
    if (path === null) {
      return;
    }
    this.branches.update((branches) => new Map(branches).set(branch.path, open));
    this.write((memory) => withBranch(memory, path, branch.path, open));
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
    const [first] = this.entriesOf(section, value, chosen).flatMap((item) => leavesOf(item));
    return this.openEntry(first ?? entry, newTab);
  }

  private openEntry(entry: MenuEntry, newTab: boolean): Promise<boolean> {
    return newTab ? this.workspace.openInNewTab(entry) : this.workspace.openFunc(entry);
  }

  private entriesOf(
    section: BootMenuItem,
    value: string | null,
    chosen: Choice | null,
  ): ProductEntry[] {
    const param = section.switcher?.param;
    return productEntries(
      section.children ?? [],
      this.label,
      chosen?.absent ?? [],
      param === undefined ? null : { param, value },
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
    };
  }

  private complete({ url, param, value }: ScopedScreen): void {
    if (this.router.getCurrentNavigation() !== null || url !== this.router.url) {
      return;
    }
    if (this.paramIn(url, param) !== null) {
      this.completed.clear();
      return;
    }
    if (this.completed.has(url)) {
      return;
    }
    this.completed.add(url);
    const tree = this.router.parseUrl(url);
    tree.queryParams = { ...tree.queryParams, [param]: value };
    void this.workspace.amend(this.router.serializeUrl(tree));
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

  private settle(path: string, address: string | null, list: ChoiceList | null): void {
    const held = rememberedValue(this.memory(), path);
    const next = settledValue(address, held, list);
    if (next !== held) {
      this.write((memory) =>
        withValue(memory, path, settledValue(address, rememberedValue(memory, path), list)),
      );
    }
  }

  private reveal(func: string): void {
    const section = this.section();
    const branch = section === null ? null : branchOf(section, func);
    if (branch !== null) {
      this.branches.update((branches) => new Map(branches).set(branch.path, true));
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
}
