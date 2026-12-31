import { PRIMARY_OUTLET, type UrlTree } from '@angular/router';
import { isIconName } from '@globalart/keel/forms';
import {
  lookup,
  type BootBrand,
  type BootMenuGroup,
  type BootMenuGrowth,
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

export interface GrowingItem extends BootMenuItem {
  growth: BootMenuGrowth;
}

export interface Nested<T> {
  tabs: readonly T[];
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

function isGrowing(item: BootMenuItem): item is GrowingItem {
  return item.growth !== undefined && item.growth !== null;
}

export function growingItems(items: readonly BootMenuItem[]): GrowingItem[] {
  return items.flatMap((item) => [
    ...(isGrowing(item) ? [item] : []),
    ...growingItems(item.children ?? []),
  ]);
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
    items.find((item) =>
      growingItems(item.children ?? []).some((branch) => branch.growth.to === func),
    ) ??
    null
  );
}

export interface SectionEntry {
  label: string;
  icon?: string | null;
}

function trailTo(
  items: readonly BootMenuItem[],
  matches: (item: BootMenuItem) => boolean,
): BootMenuItem[] | null {
  for (const item of items) {
    if (matches(item)) {
      return [item];
    }
    const deeper = trailTo(item.children ?? [], matches);
    if (deeper !== null) {
      return [item, ...deeper];
    }
  }
  return null;
}

export function sectionEntry(section: BootMenuItem, func: string): SectionEntry {
  const items = section.children ?? [];
  const leaf = trailTo(items, (item) => (item.children ?? []).length === 0 && item.func === func);
  const all = section.switcher?.all;
  if (leaf === null && all?.func === func) {
    return { label: all.label, icon: section.icon };
  }
  const trail = leaf ?? trailTo(items, (item) => item.growth?.to === func) ?? [];
  const icon = [...trail].reverse().find((item) => isIconName(item.icon))?.icon;
  return { label: trail[trail.length - 1]?.label ?? section.label, icon: icon ?? section.icon };
}

export function sectionHome(section: BootMenuItem, func: string): string {
  return section.own_menu === true ? `/${section.path}/${func}` : `/${section.path}`;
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

export const MONITOR_GROUP = 'monitor';
export const SYSTEM_GROUP = 'system';
export const ACCESS_GROUP = 'access';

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
