import type { BootMenuGroup } from '@globalart/keel/meta';

function listOf(func: string): string {
  return `${func.slice(0, func.lastIndexOf('.'))}.list`;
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
    items.find((item) => item.func === list) ??
    items.flatMap((item) => item.children ?? []).find((tab) => tab.func === list);
  return entry?.label ?? null;
}
