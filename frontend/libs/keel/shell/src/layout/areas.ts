import { isIconName } from '@globalart/keel/forms';
import type { Boot, BootMenuGroup, BootMenuItem } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';
import {
  ACCESS_GROUP,
  MONITOR_GROUP,
  SYSTEM_GROUP,
  growingItems,
  itemLeaves,
  platformGroups,
} from './sidebar';

export const SERVER_AREA = MONITOR_GROUP;
export const SETTINGS_AREA = SYSTEM_GROUP;
export const ACCOUNT_AREA = 'account';
export const ACCOUNT_KEY = 'keel.shell.areas.account';
export const ACCOUNT_ICON: PhxIconName = 'user-cog';

export interface MenuArea {
  id: string;
  label: string;
  icon: PhxIconName | null;
  platform: boolean;
  section: BootMenuItem | null;
  lists: readonly (readonly BootMenuItem[])[];
}

interface AreaHead {
  id: string;
  label: string;
  icon: string | null | undefined;
  platform: boolean;
  section: BootMenuItem | null;
}

function areasWith(head: AreaHead, lists: readonly (readonly BootMenuItem[])[]): MenuArea[] {
  const filled = lists.filter((list) => list.length > 0);
  if (filled.length === 0) {
    return [];
  }
  const icon = isIconName(head.icon) ? head.icon : null;
  return [{ ...head, icon, lists: filled }];
}

function plainItems(group: BootMenuGroup): BootMenuItem[] {
  return group.items.filter((item) => item.own_menu !== true);
}

function sectionAreas(group: BootMenuGroup, platform: boolean): MenuArea[] {
  return group.items
    .filter((item) => item.own_menu === true)
    .flatMap((section) => {
      const { path: id, label, icon } = section;
      return areasWith({ id, label, icon, platform, section }, [section.children ?? []]);
    });
}

function productAreas(groups: readonly BootMenuGroup[]): MenuArea[] {
  return groups.flatMap((group) => {
    const { id, label, icon } = group;
    const head: AreaHead = { id, label, icon, platform: false, section: null };
    return [...areasWith(head, [plainItems(group)]), ...sectionAreas(group, false)];
  });
}

function platformHead(id: string, group: BootMenuGroup): AreaHead {
  return { id, label: group.label, icon: group.icon, platform: true, section: null };
}

function serverGroups(platform: readonly BootMenuGroup[]): BootMenuGroup[] {
  return platform.filter((group) => group.id === SERVER_AREA);
}

function settingsGroups(platform: readonly BootMenuGroup[]): BootMenuGroup[] {
  const known = [ACCESS_GROUP, SERVER_AREA, SETTINGS_AREA];
  return [
    ...platform.filter((group) => group.id === ACCESS_GROUP),
    ...platform.filter((group) => group.id === SETTINGS_AREA),
    ...platform.filter((group) => !known.includes(group.id)),
  ];
}

function serverAreas(platform: readonly BootMenuGroup[]): MenuArea[] {
  return serverGroups(platform).flatMap((group) =>
    areasWith(platformHead(SERVER_AREA, group), [plainItems(group)]),
  );
}

function settingsAreas(platform: readonly BootMenuGroup[]): MenuArea[] {
  const groups = settingsGroups(platform);
  const lead = groups.find((group) => group.id === SETTINGS_AREA) ?? groups[0];
  if (lead === undefined) {
    return [];
  }
  return areasWith(platformHead(SETTINGS_AREA, lead), [groups.flatMap(plainItems)]);
}

function accountAreas(platform: readonly BootMenuGroup[]): MenuArea[] {
  const server = serverGroups(platform)
    .flatMap(plainItems)
    .map((item): BootMenuItem => ({ ...item, divided: false }));
  const settings = settingsGroups(platform).flatMap(plainItems);
  const head: AreaHead = {
    id: ACCOUNT_AREA,
    label: ACCOUNT_KEY,
    icon: ACCOUNT_ICON,
    platform: true,
    section: null,
  };
  return areasWith(head, [server, settings]);
}

function joinedWithAccount(
  products: readonly MenuArea[],
  account: readonly MenuArea[],
): MenuArea[] {
  const [only, ...more] = products;
  if (only === undefined || more.length > 0) {
    return [...products, ...account];
  }
  return [{ ...only, lists: [...only.lists, ...account.flatMap((area) => area.lists)] }];
}

export function areasOf(boot: Boot): MenuArea[] {
  const platform = platformGroups(boot.menu);
  const products = productAreas(boot.menu.filter((group) => !platform.includes(group)));
  const level = boot.principal?.level;
  const merged =
    level === 'admin' || level === 'owner'
      ? [...products, ...serverAreas(platform), ...settingsAreas(platform)]
      : joinedWithAccount(products, accountAreas(platform));
  return [...merged, ...platform.flatMap((group) => sectionAreas(group, true))];
}

export function areaItems(area: MenuArea): BootMenuItem[] {
  return area.lists.flatMap((list) => list);
}

function funcsOf(area: MenuArea): Set<string> {
  return new Set(itemLeaves(areaItems(area)).map((leaf) => leaf.func));
}

function allFunc(area: MenuArea): string | undefined {
  return area.section?.switcher?.all?.func;
}

function growsInto(area: MenuArea, func: string): boolean {
  return growingItems(areaItems(area)).some((branch) => branch.growth.to === func);
}

export function areaOfFunc(areas: readonly MenuArea[], func: string): MenuArea | null {
  return (
    areas.find(
      (area) => funcsOf(area).has(func) || allFunc(area) === func || growsInto(area, func),
    ) ?? null
  );
}

function sharedParts(left: string, right: string): number {
  const parts = left.split('.');
  const other = right.split('.');
  const differs = parts.findIndex((part, index) => part !== other[index]);
  return differs === -1 ? parts.length : differs;
}

function closestArea(areas: readonly MenuArea[], func: string): MenuArea | null {
  let closest: MenuArea | null = null;
  let most = 0;
  for (const area of areas) {
    const shared = Math.max(0, ...[...funcsOf(area)].map((leaf) => sharedParts(func, leaf)));
    if (shared > most) {
      closest = area;
      most = shared;
    }
  }
  return closest;
}

export function areaHolding(areas: readonly MenuArea[], trail: readonly string[]): MenuArea | null {
  for (const func of trail) {
    const area = areaOfFunc(areas, func);
    if (area !== null) {
      return area;
    }
  }
  return null;
}

export function areaOfTrail(areas: readonly MenuArea[], trail: readonly string[]): MenuArea | null {
  const holding = areaHolding(areas, trail);
  if (holding !== null) {
    return holding;
  }
  const [active] = trail;
  return active === undefined ? null : closestArea(areas, active);
}

export function highlightedIn(area: MenuArea, trail: readonly string[]): string | null {
  const funcs = funcsOf(area);
  const all = allFunc(area);
  const found = trail.find((func) => funcs.has(func) || func === all);
  return found !== undefined && funcs.has(found) ? found : null;
}

export function branchIn(area: MenuArea, func: string): BootMenuItem | null {
  return (
    areaItems(area).find((item) =>
      itemLeaves(item.children ?? []).some((leaf) => leaf.func === func),
    ) ?? null
  );
}
