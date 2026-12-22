import { isIconName } from '@globalart/keel/forms';
import type { BootMenuGroup, BootMenuItem } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';

export const NEUTRAL_EMPTY_ICON: PhxIconName = 'list';

function itemsOf(item: BootMenuItem): BootMenuItem[] {
  return [item, ...(item.children ?? []).flatMap(itemsOf)];
}

export function menuIconOf(menu: readonly BootMenuGroup[], func: string): PhxIconName | null {
  const item = menu
    .flatMap((group) => group.items)
    .flatMap(itemsOf)
    .find((entry) => entry.func === func && isIconName(entry.icon));
  return item !== undefined && isIconName(item.icon) ? item.icon : null;
}
