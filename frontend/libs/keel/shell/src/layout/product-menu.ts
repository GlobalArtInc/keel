import type {
  BootMenuGroup,
  BootMenuGrowth,
  BootMenuItem,
  BootSwitcher,
  CallError,
  Choice,
} from '@globalart/keel/meta';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import type { PhxIconName } from '@globalart/phoenix-ui';
import { isRecord } from '../workspace/state';
import { NARROW_DEFAULT, parseNarrow, type NarrowView } from './product-narrow';
import { leavesOf, menuEntries, sectionOf, type MenuEntry } from './sidebar';

export const MEMORY_VERSION = 1;
export const EDIT_PARAM = 'id';

export type LabelWith = (key: string, params?: Record<string, unknown>) => string;

export interface ProductEntry extends MenuEntry {
  key: string;
  path: string;
  group: string | null;
  growing: boolean;
  divided: boolean;
  scoped: boolean;
  disabled: boolean;
  tabs: ProductEntry[];
}

export interface Grown {
  list: (growth: BootMenuGrowth) => ChoiceList | null;
  rows: readonly BootMenuItem[];
}

export type EntryFlags = Pick<BootMenuItem, 'scoped' | 'narrowed'>;

export interface NarrowScope {
  param: string;
  value: string;
}

export interface Scope {
  param: string;
  value: string | null;
  narrow?: NarrowScope | null;
}

export interface ChoiceList {
  choices: readonly Choice[];
  complete: boolean;
  failure: CallError | null;
}

export interface SwitcherLink {
  kind: 'all' | 'edit' | 'create';
  icon: PhxIconName;
  url: string;
  label: string;
}

export interface SwitcherView {
  label: string;
  value: string | null;
  chosen: Choice | null;
  choices: readonly Choice[];
  links: SwitcherLink[];
  failure: string | null;
  empty: boolean;
  narrow: NarrowView | null;
}

export interface ProductView {
  id: string;
  name: string;
  icon: PhxIconName | null;
  highlighted: string | null;
  blocks: ProductEntry[][];
  switcher: SwitcherView | null;
}

export interface SectionMemory {
  value: string | null;
  narrowed?: unknown;
}

export type ProductMemory = Readonly<Record<string, SectionMemory>>;

export interface StoredMemory {
  v: typeof MEMORY_VERSION;
  sections: ProductMemory;
}

export function funcUrl(func: string): string {
  return `/${SCREEN_PATH}/${func}`;
}

export function scopedUrl(url: string, param: string, value: string): string {
  return `${url}?${encodeURIComponent(param)}=${encodeURIComponent(value)}`;
}

export function grownKey(func: string, value: string): string {
  return `${func}|${value}`;
}

export function groupPath(branch: string, group: string): string {
  return `${branch}/${group}`;
}

export function opensFunc(choice: Choice, growth: BootMenuGrowth): string {
  return choice.to ?? growth.to;
}

const UNGROWN: Grown = { list: () => null, rows: [] };

function entryUrl(
  url: string,
  item: EntryFlags,
  scope: Scope | null,
  own: readonly string[] = [],
): string {
  const value = scope?.value ?? null;
  if (scope === null || value === null) {
    return url;
  }
  const query: string[] = [];
  if (item.scoped === true) {
    query.push(queryPair(scope.param, value));
  }
  query.push(...own);
  const narrow = scope.narrow ?? null;
  if (item.narrowed === true && narrow !== null && narrow.value !== NARROW_DEFAULT) {
    query.push(queryPair(narrow.param, narrow.value));
  }
  return query.length === 0 ? url : `${url}?${query.join('&')}`;
}

function queryPair(param: string, value: string): string {
  return `${encodeURIComponent(param)}=${encodeURIComponent(value).replaceAll('%2C', ',')}`;
}

export function ownSectionOf(menu: readonly BootMenuGroup[], func: string): BootMenuItem | null {
  const section = sectionOf(menu, func);
  return section?.own_menu === true ? section : null;
}

function isAbsent(path: string, absent: readonly string[]): boolean {
  return absent.some((gone) => path === gone || path.startsWith(`${gone}/`));
}

function flagsOf(
  func: string,
  growth: BootMenuGrowth,
  rows: readonly BootMenuItem[],
): EntryFlags | null {
  if (func === growth.to) {
    return { scoped: true, narrowed: growth.narrowed === true };
  }
  return rows.find((row) => row.func === func) ?? null;
}

function grownRow(
  branch: string,
  growth: BootMenuGrowth,
  choice: Choice,
  scope: Scope,
  rows: readonly BootMenuItem[],
): ProductEntry | null {
  const func = opensFunc(choice, growth);
  const flags = flagsOf(func, growth, rows);
  if (flags === null) {
    return null;
  }
  const group = choice.group ?? null;
  return {
    func,
    url: entryUrl(funcUrl(func), flags, scope, [queryPair(growth.param, choice.value)]),
    label: choice.label,
    icon: null,
    problem: null,
    key: grownKey(func, choice.value),
    path: `${groupPath(branch, group ?? '')}/${choice.value}`,
    group,
    growing: false,
    divided: false,
    scoped: flags.scoped === true,
    disabled: false,
    tabs: [],
  };
}

function groupRow(branch: string, growth: BootMenuGrowth, group: string): ProductEntry {
  const path = groupPath(branch, group);
  return {
    func: growth.to,
    url: funcUrl(growth.to),
    label: group,
    icon: null,
    problem: null,
    key: path,
    path,
    group: null,
    growing: false,
    divided: false,
    scoped: false,
    disabled: false,
    tabs: [],
  };
}

function grownRows(
  branch: string,
  growth: BootMenuGrowth,
  choices: readonly Choice[],
  scope: Scope,
  taken: readonly BootMenuItem[],
): ProductEntry[] {
  const rows: ProductEntry[] = [];
  let group: ProductEntry | null = null;
  for (const choice of choices) {
    const row = grownRow(branch, growth, choice, scope, taken);
    if (row === null) {
      continue;
    }
    if (row.group === null) {
      group = null;
      rows.push(row);
      continue;
    }
    if (group?.label !== row.group) {
      group = groupRow(branch, growth, row.group);
      rows.push(group);
    }
    group.tabs.push(row);
  }
  return rows;
}

export function productEntries(
  items: readonly BootMenuItem[],
  label: LabelWith,
  absent: readonly string[],
  scope: Scope | null,
  grown: Grown = UNGROWN,
): ProductEntry[] {
  let pending = false;
  return items.flatMap((item): ProductEntry[] => {
    const children = item.children ?? [];
    const tabs = productEntries(children, label, absent, scope, grown);
    const divided = pending || item.divided === true;
    if (isAbsent(item.path, absent) || (children.length > 0 && tabs.length === 0)) {
      pending = divided;
      return [];
    }
    pending = false;
    const bound = item.scoped === true ? scope : null;
    const growth = scope === null || scope.value === null ? null : (item.growth ?? null);
    const list = growth === null ? null : grown.list(growth);
    const rows =
      growth === null || scope === null
        ? tabs
        : [...tabs, ...grownRows(item.path, growth, list?.choices ?? [], scope, grown.rows)];
    return menuEntries([{ ...item, children: [] }], label).map((entry): ProductEntry => ({
      ...entry,
      url: entryUrl(entry.url, item, scope),
      key: entry.func,
      path: item.path,
      group: null,
      growing: growth !== null && list === null,
      divided,
      scoped: bound !== null,
      disabled: bound !== null && bound.value === null,
      tabs: rows,
    }));
  });
}

export function splitAtDividers(entries: readonly ProductEntry[]): ProductEntry[][] {
  const blocks: ProductEntry[][] = [];
  for (const entry of entries) {
    const block = blocks[blocks.length - 1];
    if (block === undefined || entry.divided) {
      blocks.push([entry]);
    } else {
      block.push(entry);
    }
  }
  return blocks;
}

export function destinationOf(
  entries: readonly ProductEntry[],
  highlighted: string | null,
  fallback: string | null = null,
): ProductEntry | null {
  const scoped = entries
    .flatMap((entry) => leavesOf(entry))
    .filter((entry) => entry.scoped && !entry.disabled);
  return (
    scoped.find((entry) => entry.key === highlighted) ??
    scoped.find((entry) => entry.key === fallback) ??
    scoped[0] ??
    null
  );
}

function mayExist(list: ChoiceList | null, value: string): boolean {
  return list === null || !list.complete || list.choices.some((choice) => choice.value === value);
}

export function firstKnown(
  candidates: readonly (string | null)[],
  list: ChoiceList | null,
): string | null {
  return (
    candidates.find((value): value is string => value !== null && mayExist(list, value)) ?? null
  );
}

export function pickValue(
  address: string | null,
  remembered: string | null,
  list: ChoiceList | null,
): string | null {
  if (list !== null && list.complete && list.choices.length === 0) {
    return null;
  }
  if (address !== null) {
    return address;
  }
  if (remembered !== null && mayExist(list, remembered)) {
    return remembered;
  }
  return list?.choices[0]?.value ?? null;
}

export function settledValue(
  address: string | null,
  remembered: string | null,
  list: ChoiceList | null,
): string | null {
  if (list === null || (list.failure !== null && list.choices.length === 0)) {
    return remembered;
  }
  if (address !== null && mayExist(list, address)) {
    return address;
  }
  return remembered !== null && mayExist(list, remembered) ? remembered : null;
}

export function switcherLinks(
  switcher: BootSwitcher,
  chosen: Choice | null,
  label: LabelWith,
): SwitcherLink[] {
  const { all, edit, create } = switcher;
  const links: SwitcherLink[] = [];
  if (all) {
    links.push({ kind: 'all', icon: 'list-tree', url: funcUrl(all.func), label: label(all.label) });
  }
  if (edit && chosen !== null) {
    links.push({
      kind: 'edit',
      icon: 'pencil',
      url: scopedUrl(funcUrl(edit.func), EDIT_PARAM, chosen.value),
      label: label(edit.label, { name: chosen.label }),
    });
  }
  if (create) {
    links.push({
      kind: 'create',
      icon: 'plus',
      url: funcUrl(create.func),
      label: label(create.label),
    });
  }
  return links;
}

function isSectionMemory(value: unknown): value is SectionMemory {
  if (!isRecord(value)) {
    return false;
  }
  const chosen = value['value'];
  return chosen === null || typeof chosen === 'string';
}

function isStoredMemory(value: unknown): value is StoredMemory {
  if (!isRecord(value) || value['v'] !== MEMORY_VERSION) {
    return false;
  }
  const sections = value['sections'];
  return isRecord(sections) && Object.values(sections).every(isSectionMemory);
}

function ownFields({ value, narrowed }: SectionMemory): SectionMemory {
  return narrowed === undefined ? { value } : { value, narrowed };
}

function ownSections(sections: ProductMemory): ProductMemory {
  return Object.fromEntries(
    Object.entries(sections).map(([path, section]) => [path, ownFields(section)]),
  );
}

export function parseMemory(raw: string | null): ProductMemory {
  if (raw === null) {
    return {};
  }
  try {
    const value: unknown = JSON.parse(raw);
    return isStoredMemory(value) ? ownSections(value.sections) : {};
  } catch {
    return {};
  }
}

function sectionMemory(memory: ProductMemory, section: string): SectionMemory {
  return memory[section] ?? { value: null };
}

export function rememberedValue(memory: ProductMemory, section: string): string | null {
  return sectionMemory(memory, section).value;
}

export function withValue(
  memory: ProductMemory,
  section: string,
  value: string | null,
): ProductMemory {
  return { ...memory, [section]: { ...sectionMemory(memory, section), value } };
}

export function rememberedNarrow(
  memory: ProductMemory,
  section: string,
  value: string,
): string | null {
  const held = sectionMemory(memory, section).narrowed;
  return isRecord(held) ? parseNarrow(held[value]) : null;
}

export function withNarrow(
  memory: ProductMemory,
  section: string,
  value: string,
  narrow: string,
): ProductMemory {
  const held = sectionMemory(memory, section);
  const stored = isRecord(held.narrowed) ? held.narrowed : {};
  const kept: [string, unknown][] = Object.entries(stored).filter(([key]) => key !== value);
  if (narrow !== NARROW_DEFAULT) {
    kept.push([value, narrow]);
  }
  return { ...memory, [section]: { ...held, narrowed: Object.fromEntries(kept) } };
}
