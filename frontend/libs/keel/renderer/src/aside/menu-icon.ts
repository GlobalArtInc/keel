import { isIconName } from '@globalart/keel/forms';
import type { BootMenuGroup, BootMenuItem } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';

interface Found {
  icon: PhxIconName | null;
}

function search(
  items: readonly BootMenuItem[],
  func: string,
  above: PhxIconName | null,
): Found | null {
  for (const item of items) {
    const icon = isIconName(item.icon) ? item.icon : above;
    const below = search(item.children ?? [], func, icon);
    if (below !== null) {
      return below;
    }
    if (item.func === func) {
      return { icon };
    }
  }
  return null;
}

export function menuIconOf(menu: readonly BootMenuGroup[], func: string): PhxIconName | null {
  const items = menu.flatMap((group) => group.items);
  return search(items, func, null)?.icon ?? null;
}
