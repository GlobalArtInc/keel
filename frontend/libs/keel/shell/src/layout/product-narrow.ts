import type { Choice } from '@globalart/keel/meta';

export const NARROW_DEFAULT = '';
export const NARROW_ALL = '*';
export const NARROW_LIMIT = 50;

const SEPARATOR = ',';
const NAME = /^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$/;

export interface NarrowView {
  label: string;
  func: string;
  scopeParam: string;
  scopeValue: string;
  value: string;
  dimmed: boolean;
}

export interface NarrowItem {
  value: string;
  label: string;
  hint: string | null;
  tag: string | null;
  gone: boolean;
}

export interface NarrowSource {
  choices: readonly Choice[];
  complete: boolean;
}

export function isName(value: string): boolean {
  return NAME.test(value);
}

export function namesOf(value: string): string[] {
  return value === NARROW_DEFAULT || value === NARROW_ALL ? [] : value.split(SEPARATOR);
}

export function valueOfNames(names: readonly string[]): string {
  return [...names].sort().join(SEPARATOR);
}

export function parseNarrow(raw: unknown): string | null {
  if (typeof raw !== 'string') {
    return null;
  }
  if (raw === NARROW_ALL) {
    return NARROW_ALL;
  }
  const names = [...new Set(raw.split(SEPARATOR).filter(isName))].slice(0, NARROW_LIMIT);
  return names.length === 0 ? null : names.join(SEPARATOR);
}

export function narrowItems(
  source: NarrowSource | null,
  known: NarrowSource | null,
  pinned: readonly string[],
  query: string,
): NarrowItem[] {
  const wanted = query.trim().toLowerCase();
  const listed = new Map(
    (source?.choices ?? [])
      .filter((choice) => isName(choice.value))
      .map((choice) => [choice.value, choice]),
  );
  const held = new Set(known?.choices.map((choice) => choice.value));
  const itemOf = (value: string): NarrowItem => {
    const choice = listed.get(value) ?? known?.choices.find((entry) => entry.value === value);
    return {
      value,
      label: choice?.label ?? value,
      hint: choice?.hint ?? null,
      tag: choice?.tag ?? null,
      gone: known?.complete === true && !held.has(value),
    };
  };
  const first = new Set(pinned);
  return [...pinned, ...[...listed.keys()].filter((value) => !first.has(value))]
    .map(itemOf)
    .filter((item) => item.label.toLowerCase().includes(wanted));
}
