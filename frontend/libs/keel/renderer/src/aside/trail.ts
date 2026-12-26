import { isObject } from '@globalart/keel/forms';

export const ASIDE_STATE = 'keelAside';

export interface AsideStep {
  at: string | null;
  label: string | null;
  name: string;
}

export interface AsideEntry {
  row: string;
  at: string | null;
  base: string;
  label: string | null;
  back: AsideStep[];
  owned: number;
  linked: boolean;
}

export interface KeptEntry extends AsideEntry {
  wide: boolean;
}

function isTextOrNull(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

function stepOf(value: unknown): AsideStep | null {
  if (!isObject(value)) {
    return null;
  }
  const at = value['at'];
  const label = value['label'];
  const name = value['name'];
  return isTextOrNull(at) && isTextOrNull(label) && typeof name === 'string'
    ? { at, label, name }
    : null;
}

export function entryOf(state: unknown): KeptEntry | null {
  const held = isObject(state) ? state[ASIDE_STATE] : null;
  if (!isObject(held) || !Array.isArray(held['back'])) {
    return null;
  }
  const row = held['row'];
  const at = held['at'];
  const base = held['base'];
  const label = held['label'];
  const owned = held['owned'];
  const back = held['back'].map(stepOf);
  if (
    typeof row !== 'string' ||
    typeof base !== 'string' ||
    !isTextOrNull(at) ||
    !isTextOrNull(label) ||
    typeof owned !== 'number' ||
    !Number.isInteger(owned) ||
    owned < 0 ||
    !back.every((step): step is AsideStep => step !== null)
  ) {
    return null;
  }
  return {
    row,
    at,
    base,
    label,
    back,
    owned,
    linked: held['linked'] !== false,
    wide: held['wide'] === true,
  };
}

export function pageOf(state: unknown): number | null {
  const page = isObject(state) ? state['ɵrouterPageId'] : null;
  return typeof page === 'number' ? page : null;
}

export function reachOf(entry: AsideEntry): number {
  return Math.max(0, entry.linked ? entry.owned : entry.owned - 1);
}
