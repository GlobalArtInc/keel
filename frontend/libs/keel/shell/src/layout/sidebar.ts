import { PRIMARY_OUTLET, type UrlTree } from '@angular/router';
import { isIconName } from '@globalart/keel/forms';
import {
  lookup,
  type Boot,
  type BootBrand,
  type BootMenuGroup,
  type BootMenuItem,
  type BootProduct,
  type Level,
  type Messages,
} from '@globalart/keel/meta';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import type { PhxIconName } from '@globalart/phoenix-ui';

export const PLATFORM_LEVEL_PREFIX = 'keel.level';
export const PRODUCT_PREFIX = 'product';

export type Translate = (key: string) => string;

export interface MenuEntry {
  func: string;
  url: string;
  label: string;
  icon: PhxIconName | null;
  problem: string | null;
  tabs: MenuEntry[];
}

export interface Nested<T> {
  tabs: readonly T[];
}

export interface SidebarGroup {
  id: string;
  label: string;
  items: MenuEntry[];
}

export interface BrandView {
  name: string;
  logo: string | null;
  mark: string | null;
  initial: string;
}

export function menuEntries(items: readonly BootMenuItem[], label: Translate): MenuEntry[] {
  return items.map((item): MenuEntry => ({
    func: item.func,
    url: `/${SCREEN_PATH}/${item.func}`,
    label: label(item.label),
    icon: isIconName(item.icon) ? item.icon : null,
    problem: item.badge?.problem ?? null,
    tabs: menuEntries(item.children ?? [], label),
  }));
}

export function leavesOf<T extends Nested<T>>(entry: T): T[] {
  return entry.tabs.length === 0 ? [entry] : entry.tabs.flatMap((tab) => leavesOf(tab));
}

export function itemLeaves(items: readonly BootMenuItem[]): BootMenuItem[] {
  return items.flatMap((item) => {
    const children = item.children ?? [];
    return children.length === 0 ? [item] : itemLeaves(children);
  });
}

export function problemKeysOf(entry: MenuEntry): string[] {
  const own = leavesOf(entry).map((leaf) => leaf.problem);
  return [...new Set(own.filter((key): key is string => key !== null))];
}

function ownsFunc(tabs: readonly { func: string }[], func: string): boolean {
  return tabs.some((tab) => tab.func === func);
}

export function sectionOf(menu: readonly BootMenuGroup[], func: string): BootMenuItem | null {
  const items = menu.flatMap((group) => group.items);
  return (
    items.find((item) => ownsFunc(itemLeaves(item.children ?? []), func)) ??
    items.find((item) => item.switcher?.all?.func === func) ??
    null
  );
}

export function sectionEntryOf(
  groups: readonly SidebarGroup[],
  func: string | null,
): MenuEntry | null {
  if (func === null) {
    return null;
  }
  return (
    groups
      .flatMap((group) => group.items)
      .find((entry) =>
        ownsFunc(
          entry.tabs.flatMap((tab) => leavesOf(tab)),
          func,
        ),
      ) ?? null
  );
}

export function screenFunc(tree: UrlTree): string | null {
  const segments =
    tree.root.children[PRIMARY_OUTLET]?.segments.map((segment) => segment.path) ?? [];
  const [first, func, ...rest] = segments;
  return first === SCREEN_PATH && func !== undefined && rest.length === 0 ? func : null;
}

export function productGroups(menu: readonly BootMenuGroup[], product: string): BootMenuGroup[] {
  return menu.filter((group) => group.product === product);
}

export function platformGroups(menu: readonly BootMenuGroup[]): BootMenuGroup[] {
  return menu.filter((group) => group.product === null || group.product === undefined);
}

export const MAIN_GROUP = 'main';
export const MONITOR_GROUP = 'monitor';
export const SYSTEM_GROUP = 'system';
export const ACCESS_GROUP = 'access';

function ordered(items: readonly BootMenuItem[]): BootMenuItem[] {
  return items
    .map((item, index) => ({ item, index }))
    .sort((a, b) => (a.item.order ?? 0) - (b.item.order ?? 0) || a.index - b.index)
    .map(({ item }) => item);
}

function mainItems(boot: Boot): BootMenuItem[] {
  return boot.products.flatMap((product) =>
    productGroups(boot.menu, product.id).flatMap((group) => group.items),
  );
}

function platformItems(menu: readonly BootMenuGroup[], ids: readonly string[]): BootMenuItem[] {
  return ids.flatMap((id) =>
    platformGroups(menu)
      .filter((group) => group.id === id)
      .flatMap((group) => group.items),
  );
}

function otherPlatformGroups(menu: readonly BootMenuGroup[]): BootMenuGroup[] {
  const known = [ACCESS_GROUP, MONITOR_GROUP, SYSTEM_GROUP];
  return platformGroups(menu).filter((group) => !known.includes(group.id));
}

function groupLabel(
  menu: readonly BootMenuGroup[],
  ids: readonly string[],
  label: Translate,
): string {
  const group = ids
    .map((id) => platformGroups(menu).find((candidate) => candidate.id === id))
    .find((candidate) => candidate !== undefined);
  return group === undefined ? '' : label(group.label);
}

export function sidebarOf(boot: Boot, label: Translate): SidebarGroup[] {
  const system = [ACCESS_GROUP, SYSTEM_GROUP];
  const trailing = otherPlatformGroups(boot.menu);
  const groups: SidebarGroup[] = [
    {
      id: MAIN_GROUP,
      label: label(boot.brand.name),
      items: menuEntries(ordered(mainItems(boot)), label),
    },
    {
      id: MONITOR_GROUP,
      label: groupLabel(boot.menu, [MONITOR_GROUP], label),
      items: menuEntries(platformItems(boot.menu, [MONITOR_GROUP]), label),
    },
    {
      id: SYSTEM_GROUP,
      label: groupLabel(boot.menu, [SYSTEM_GROUP, ACCESS_GROUP], label),
      items: menuEntries(
        [...platformItems(boot.menu, system), ...trailing.flatMap((group) => group.items)],
        label,
      ),
    },
  ];
  return groups.filter((group) => group.items.length > 0);
}

export function brandOf(brand: BootBrand, label: Translate): BrandView {
  const name = label(brand.name);
  return {
    name,
    logo: brand.logo ?? null,
    mark: brand.mark ?? null,
    initial: [...name][0]?.toLocaleUpperCase() ?? '',
  };
}

export function levelKey(products: readonly BootProduct[], level: Level): string {
  return products.length === 1
    ? `${PRODUCT_PREFIX}.${products[0].id}.level.${level}`
    : `${PLATFORM_LEVEL_PREFIX}.${level}`;
}

export function levelLabel(
  products: readonly BootProduct[],
  level: Level,
  messages: Messages,
  label: Translate,
): string {
  return lookup(messages, levelKey(products, level)) ?? label(`${PLATFORM_LEVEL_PREFIX}.${level}`);
}
