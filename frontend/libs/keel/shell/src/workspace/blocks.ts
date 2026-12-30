import type { PhxTab } from '@globalart/phoenix-ui';

export function anchored(tab: PhxTab): boolean {
  return tab.fixed === true || tab.pinned === true;
}

export function blocksOf<T extends PhxTab>(tabs: readonly T[]): T[][] {
  const blocks: T[][] = [];
  for (const tab of tabs) {
    const block = blocks[blocks.length - 1];
    if (block !== undefined && tab.group !== undefined && block[0].group === tab.group) {
      block.push(tab);
    } else {
      blocks.push([tab]);
    }
  }
  return blocks;
}

export function blockOf<T extends PhxTab>(tabs: readonly T[], id: string): T[] {
  return blocksOf(tabs).find((block) => block.some((tab) => tab.id === id)) ?? [];
}

export function previousInBlock<T extends PhxTab>(tabs: readonly T[], id: string): T | null {
  const block = blockOf(tabs, id);
  return block[block.findIndex((tab) => tab.id === id) - 1] ?? null;
}

export function nextInBlock<T extends PhxTab>(tabs: readonly T[], id: string): T | null {
  const block = blockOf(tabs, id);
  return block[block.findIndex((tab) => tab.id === id) + 1] ?? null;
}

export function fromInBlock<T extends PhxTab>(tabs: readonly T[], id: string): T[] {
  const block = blockOf(tabs, id);
  return block.slice(block.findIndex((tab) => tab.id === id));
}
