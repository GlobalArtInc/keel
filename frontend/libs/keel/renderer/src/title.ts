import type { BootMenuGroup, BootMenuItem } from '@globalart/keel/meta';

function listOf(func: string): string {
  return `${func.slice(0, func.lastIndexOf('.'))}.list`;
}

function leavesOf(items: readonly BootMenuItem[]): BootMenuItem[] {
  return items.flatMap((item) => {
    const children = item.children ?? [];
    return children.length === 0 ? [item] : leavesOf(children);
  });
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

export function pathKeyOf(menu: readonly BootMenuGroup[], func: string): string | null {
  const items = menu.flatMap((group) => group.items);
  const leaf = trailTo(items, (item) => (item.children ?? []).length === 0 && item.func === func);
  const above = leaf?.slice(0, -1) ?? trailTo(items, (item) => item.growth?.to === func) ?? [];
  return [...above].reverse().find((item) => item.own_menu !== true)?.label ?? null;
}

export function titleKeyOf(
  menu: readonly BootMenuGroup[],
  func: string,
  own: string | null,
): string | null {
  if (own !== null) {
    return own;
  }
  const list = listOf(func);
  const items = menu.flatMap((group) => group.items);
  const entry =
    items.find((item) => item.func === list) ?? leavesOf(items).find((leaf) => leaf.func === list);
  return entry?.label ?? null;
}
