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
