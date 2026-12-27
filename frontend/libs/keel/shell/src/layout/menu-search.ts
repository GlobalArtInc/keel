import type { PhxIconName } from '@globalart/phoenix-ui';
import type { HitPart, MenuHit } from './area-view';
import type { ProductEntry } from './product-menu';
import { leavesOf } from './sidebar';

export interface HitSource {
  area: string;
  key: string;
  func: string;
  url: string;
  icon: PhxIconName | null;
  label: string;
  place: string;
}

interface RankedHit {
  rank: number;
  hit: MenuHit;
}

export function hitSources(
  area: string,
  areaLabel: string | null,
  entries: readonly ProductEntry[],
): HitSource[] {
  return entries.flatMap((entry) => {
    const branch = entry.tabs.length > 0 ? entry : null;
    const branchLabel = branch === null || branch.label === areaLabel ? null : branch.label;
    return leavesOf(entry).map((leaf): HitSource => ({
      area,
      key: leaf.key,
      func: leaf.func,
      url: leaf.url,
      icon: branch?.icon ?? leaf.icon,
      label: leaf.label,
      place: [areaLabel, leaf.group ?? branchLabel].filter(Boolean).join(', '),
    }));
  });
}

function holdsWords(source: HitSource, words: readonly string[]): boolean {
  const label = source.label.toLocaleLowerCase();
  const place = source.place.toLocaleLowerCase();
  return words.every((word) => label.includes(word) || place.includes(word));
}

function rankOf(label: string, needle: string): number {
  const lower = label.toLocaleLowerCase();
  if (lower.startsWith(needle)) {
    return 0;
  }
  return lower.includes(needle) ? 1 : 2;
}

function partsOf(label: string, needle: string): HitPart[] {
  const lower = label.toLocaleLowerCase();
  const parts: HitPart[] = [];
  let from = 0;
  for (let at = lower.indexOf(needle); at !== -1; at = lower.indexOf(needle, from)) {
    const end = at + needle.length;
    parts.push({ text: label.slice(from, at), match: false });
    parts.push({ text: label.slice(at, end), match: true });
    from = end;
  }
  parts.push({ text: label.slice(from), match: false });
  return parts.filter((part) => part.text !== '');
}

export function searchHits(query: string, sources: readonly HitSource[]): MenuHit[] {
  const needle = query.trim().toLocaleLowerCase();
  if (needle === '') {
    return [];
  }
  const words = needle.split(/\s+/);
  return sources
    .filter((source) => holdsWords(source, words))
    .map(({ area, key, func, url, icon, label, place }): RankedHit => ({
      rank: rankOf(label, needle),
      hit: { area, key, func, url, icon, parts: partsOf(label, needle), place },
    }))
    .sort((left, right) => left.rank - right.rank)
    .map(({ hit }) => hit);
}
