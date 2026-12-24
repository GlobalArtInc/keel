import type { BootShortcut, BootWidget, DashboardLayout } from '@globalart/keel/meta';

export const REFRESH_DEFAULT = 60;
export const REFRESH_MIN = 10;
export const REFRESH_MAX = 3600;
export const REFRESH_PRESETS: readonly number[] = [0, 10, 30, 60, 300, 900, 3600];

export interface HomeLayout {
  widgets: readonly BootWidget[];
  tiles: readonly BootShortcut[];
  refresh: number;
}

export function layoutOf(home: HomeLayout): DashboardLayout {
  return {
    order: home.widgets.map((widget) => widget.func),
    hidden: home.widgets.filter((widget) => widget.hidden === true).map((widget) => widget.func),
    collapsed: home.widgets
      .filter((widget) => widget.collapsed === true)
      .map((widget) => widget.func),
    shortcuts_hidden: home.tiles.filter((tile) => tile.hidden === true).map((tile) => tile.screen),
    refresh: home.refresh,
  };
}

export function reordered(widgets: readonly BootWidget[], order: readonly string[]): BootWidget[] {
  const rank = new Map(order.map((func, index) => [func, index]));
  const placed = widgets.filter((widget) => rank.has(widget.func));
  placed.sort((a, b) => (rank.get(a.func) ?? 0) - (rank.get(b.func) ?? 0));
  return [...placed, ...widgets.filter((widget) => !rank.has(widget.func))];
}

export function withHidden(
  widgets: readonly BootWidget[],
  func: string,
  hidden: boolean,
): BootWidget[] {
  return widgets.map((widget) => (widget.func === func ? { ...widget, hidden } : widget));
}

export function withCollapsed(
  widgets: readonly BootWidget[],
  func: string,
  collapsed: boolean,
): BootWidget[] {
  return widgets.map((widget) => (widget.func === func ? { ...widget, collapsed } : widget));
}

export function withEveryWidgetShown(widgets: readonly BootWidget[]): BootWidget[] {
  return widgets.map((widget) => ({ ...widget, hidden: false }));
}

export function withTileHidden(
  tiles: readonly BootShortcut[],
  screen: string,
  hidden: boolean,
): BootShortcut[] {
  return tiles.map((tile) => (tile.screen === screen ? { ...tile, hidden } : tile));
}

export function refreshChoices(current: number): number[] {
  return REFRESH_PRESETS.includes(current)
    ? [...REFRESH_PRESETS]
    : [...REFRESH_PRESETS, current].sort((a, b) => a - b);
}

export function refreshOf(boot: number | null | undefined): number {
  return boot === null || boot === undefined ? REFRESH_DEFAULT : boot;
}
