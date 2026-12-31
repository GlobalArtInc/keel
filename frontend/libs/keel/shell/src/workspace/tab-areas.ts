import { Injectable, computed, inject, signal } from '@angular/core';
import { KeelBoot } from '@globalart/keel/client';
import { PhxTabsService, type PhxTab } from '@globalart/phoenix-ui';
import { areaOfTrail, areasOf, type MenuArea } from '../layout/areas';
import { blockOf, blocksOf } from './blocks';
import { isTabData } from './state';

export interface OtherArea {
  area: MenuArea;
  tabs: PhxTab[];
}

export function areaOfFuncs(areas: readonly MenuArea[], funcs: readonly string[]): string | null {
  return funcs.length === 0 ? null : ((areaOfTrail(areas, funcs) ?? areas[0])?.id ?? null);
}

export function areaOfBlock(areas: readonly MenuArea[], block: readonly PhxTab[]): string | null {
  const funcs = block.flatMap(({ data }) =>
    isTabData(data) && data.func !== null ? [data.func] : [],
  );
  return areaOfFuncs(areas, funcs);
}

export function areaOfTab(
  areas: readonly MenuArea[],
  tabs: readonly PhxTab[],
  id: string,
): string | null {
  return areaOfBlock(areas, blockOf(tabs, id));
}

function ownTabs(
  areas: readonly MenuArea[],
  tabs: readonly PhxTab[],
  area: string | null,
): PhxTab[] {
  return blocksOf(tabs)
    .filter((block) => areaOfBlock(areas, block) === area)
    .flat();
}

export function tabsInArea(
  areas: readonly MenuArea[],
  tabs: readonly PhxTab[],
  area: string | null,
): PhxTab[] {
  return blocksOf(tabs)
    .filter((block) => {
      const owner = areaOfBlock(areas, block);
      return owner === null || owner === area;
    })
    .flat();
}

export function otherAreas(
  areas: readonly MenuArea[],
  tabs: readonly PhxTab[],
  shown: string | null,
): OtherArea[] {
  return areas
    .filter((area) => area.id !== shown)
    .map((area) => ({ area, tabs: ownTabs(areas, tabs, area.id) }))
    .filter((other) => other.tabs.length > 0);
}

export function latestOf(tabs: readonly PhxTab[]): PhxTab | null {
  const used = (tab: PhxTab): number => (isTabData(tab.data) ? tab.data.lastActive : 0);
  const [latest] = [...tabs].sort((first, second) => used(second) - used(first));
  return latest ?? null;
}

export function neighbourOf(scope: readonly PhxTab[], closing: readonly PhxTab[]): PhxTab | null {
  const [first] = closing;
  const index = scope.findIndex((tab) => tab.id === first?.id);
  const left = scope.filter((tab) => !closing.some((gone) => gone.id === tab.id));
  return left[Math.min(index, left.length - 1)] ?? null;
}

@Injectable({ providedIn: 'root' })
export class KeelTabAreas {
  private readonly boot = inject(KeelBoot);
  private readonly tabs = inject(PhxTabsService);
  private readonly visited = signal<string | null>(null);

  readonly areas = computed((): MenuArea[] => {
    const payload = this.boot.payload();
    return payload === null ? [] : areasOf(payload);
  });
  readonly shown = computed((): string | null => {
    const areas = this.areas();
    const tabs = this.tabs.tabs();
    const active = this.tabs.activeId();
    const own = active === null ? null : areaOfTab(areas, tabs, active);
    if (own !== null) {
      return own;
    }
    const visited = this.visited();
    if (areas.some((area) => area.id === visited)) {
      return visited;
    }
    const used = latestOf(tabs.filter((tab) => isTabData(tab.data) && tab.data.func !== null));
    return used === null ? (areas[0]?.id ?? null) : areaOfTab(areas, tabs, used.id);
  });
  private readonly outside = computed(() => {
    const active = this.tabs.activeId();
    return this.areas().length > 1 && active !== null && this.of(active) === null;
  });
  readonly strip = computed(() =>
    tabsInArea(this.areas(), this.tabs.tabs(), this.outside() ? null : this.shown()),
  );
  readonly others = computed(() =>
    this.outside() ? [] : otherAreas(this.areas(), this.tabs.tabs(), this.shown()),
  );

  of(id: string): string | null {
    return areaOfTab(this.areas(), this.tabs.tabs(), id);
  }

  ofFunc(func: string): string | null {
    return areaOfFuncs(this.areas(), [func]);
  }

  around(id: string): PhxTab[] {
    const own = this.of(id);
    return own === null ? this.strip() : tabsInArea(this.areas(), this.tabs.tabs(), own);
  }

  latest(area: string): PhxTab | null {
    return latestOf(ownTabs(this.areas(), this.tabs.tabs(), area));
  }

  visit(id: string): void {
    const area = this.of(id);
    if (area !== null) {
      this.visited.set(area);
    }
  }

  forget(): void {
    this.visited.set(null);
  }
}
