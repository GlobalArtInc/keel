import type { PageColumns } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';

export interface Placement {
  key: string;
  before: string | null;
}

export interface PageChoice {
  hidden: string[] | null;
  placements: Placement[] | null;
}

export function declaredPlacements(page: PageColumns): Placement[] {
  const before = page.before ?? null;
  return page.items.map(({ key }) => ({ key, before }));
}

export function woven(keys: readonly string[], placements: readonly Placement[]): string[] {
  const placed = new Set(placements.map(({ key }) => key));
  const result = keys.filter((key) => !placed.has(key));
  for (const { key, before } of placements) {
    const at = before === null ? -1 : result.indexOf(before);
    result.splice(at < 0 ? result.length : at, 0, key);
  }
  return result;
}

export function movedPlacements(order: readonly string[], held: readonly Placement[]): Placement[] {
  const fromPage = new Set(held.map(({ key }) => key));
  const moved = order.flatMap((key, index) =>
    fromPage.has(key)
      ? [{ key, before: order.slice(index + 1).find((next) => !fromPage.has(next)) ?? null }]
      : [],
  );
  return [...moved, ...held.filter(({ key }) => !order.includes(key))];
}

export function withPageColumns(
  declared: readonly PhxColumn<Row>[],
  brought: readonly PhxColumn<Row>[],
  before: string | null,
): PhxColumn<Row>[] {
  const byKey = new Map([...declared, ...brought].map((column) => [column.key, column] as const));
  return woven(
    declared.map(({ key }) => key),
    brought.map(({ key }) => ({ key, before })),
  ).flatMap((key) => byKey.get(key) ?? []);
}

export function hiddenWithPage(
  hidden: string[] | null,
  page: PageColumns | null,
  chosen: readonly string[] | null,
): string[] | null {
  if (page === null) {
    return hidden;
  }
  const keys = new Set(page.items.map(({ key }) => key));
  const taken = hidden ?? [];
  const off =
    chosen ??
    page.items.filter((item) => item.hidden || taken.includes(item.key)).map(({ key }) => key);
  const all = [...taken.filter((key) => !keys.has(key)), ...off];
  return all.length === 0 && hidden === null ? null : all;
}
