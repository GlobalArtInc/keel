import type {
  BootMenuGroup,
  BootMenuItem,
  BootSwitcher,
  CallError,
  Choice,
} from '@globalart/keel/meta';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import type { PhxIconName } from '@globalart/phoenix-ui';
import { isRecord } from '../workspace/state';
import { NARROW_DEFAULT, parseNarrow, type NarrowView } from './product-narrow';
import { itemLeaves, leavesOf, menuEntries, sectionOf, type MenuEntry } from './sidebar';

export const MEMORY_VERSION = 1;
export const EDIT_PARAM = 'id';

export type LabelWith = (key: string, params?: Record<string, unknown>) => string;

export interface ProductEntry extends MenuEntry {
  path: string;
  divided: boolean;
  scoped: boolean;
  disabled: boolean;
  tabs: ProductEntry[];
}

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
  path: string;
  name: string;
  icon: PhxIconName | null;
  highlighted: string | null;
  blocks: ProductEntry[][];
  switcher: SwitcherView | null;
}

export interface SectionMemory {
  value: string | null;
  branches: Readonly<Record<string, boolean>>;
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

function entryUrl(url: string, item: BootMenuItem, scope: Scope | null): string {
  const value = scope?.value ?? null;
  if (scope === null || value === null) {
    return url;
  }
  const query: string[] = [];
  if (item.scoped === true) {
    query.push(queryPair(scope.param, value));
  }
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

export function shownSection(
  menu: readonly BootMenuGroup[],
  trail: readonly string[],
): BootMenuItem | null {
  for (const func of trail) {
    const section = ownSectionOf(menu, func);
    if (section !== null) {
      return section;
    }
  }
  const [active] = trail;
  if (active === undefined) {
    return null;
  }
  const [product] = active.split('.');
  return (
    menu
      .filter((group) => group.product === product)
      .flatMap((group) => group.items)
      .find((item) => item.own_menu === true) ?? null
  );
}

export function highlightedFunc(section: BootMenuItem, trail: readonly string[]): string | null {
  const funcs = new Set(itemLeaves(section.children ?? []).map((leaf) => leaf.func));
  const all = section.switcher?.all?.func;
  const found = trail.find((func) => funcs.has(func) || func === all);
  return found !== undefined && funcs.has(found) ? found : null;
}

export function branchOf(section: BootMenuItem, func: string): BootMenuItem | null {
  return (
    (section.children ?? []).find((child) =>
      itemLeaves(child.children ?? []).some((leaf) => leaf.func === func),
    ) ?? null
  );
}

function isAbsent(path: string, absent: readonly string[]): boolean {
  return absent.some((gone) => path === gone || path.startsWith(`${gone}/`));
}

export function productEntries(
  items: readonly BootMenuItem[],
  label: LabelWith,
  absent: readonly string[],
  scope: Scope | null,
): ProductEntry[] {
  let pending = false;
  return items.flatMap((item): ProductEntry[] => {
    const children = item.children ?? [];
    const tabs = productEntries(children, label, absent, scope);
    const divided = pending || item.divided === true;
    if (isAbsent(item.path, absent) || (children.length > 0 && tabs.length === 0)) {
      pending = divided;
      return [];
    }
    pending = false;
    const bound = item.scoped === true ? scope : null;
    return menuEntries([{ ...item, children: [] }], label).map((entry): ProductEntry => ({
      ...entry,
      url: entryUrl(entry.url, item, scope),
      path: item.path,
      divided,
      scoped: bound !== null,
      disabled: bound !== null && bound.value === null,
      tabs,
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
): ProductEntry | null {
  const scoped = entries
    .flatMap((entry) => leavesOf(entry))
    .filter((entry) => entry.scoped && !entry.disabled);
  return scoped.find((entry) => entry.func === highlighted) ?? scoped[0] ?? null;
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
  const branches = value['branches'];
  return (
    (chosen === null || typeof chosen === 'string') &&
    isRecord(branches) &&
    Object.values(branches).every((open) => typeof open === 'boolean')
  );
}

function isStoredMemory(value: unknown): value is StoredMemory {
  if (!isRecord(value) || value['v'] !== MEMORY_VERSION) {
    return false;
  }
  const sections = value['sections'];
  return isRecord(sections) && Object.values(sections).every(isSectionMemory);
}

export function parseMemory(raw: string | null): ProductMemory {
  if (raw === null) {
    return {};
  }
  try {
    const value: unknown = JSON.parse(raw);
    return isStoredMemory(value) ? value.sections : {};
  } catch {
    return {};
  }
}

function sectionMemory(memory: ProductMemory, section: string): SectionMemory {
  return memory[section] ?? { value: null, branches: {} };
}

export function rememberedValue(memory: ProductMemory, section: string): string | null {
  return sectionMemory(memory, section).value;
}

export function rememberedBranch(memory: ProductMemory, section: string, branch: string): boolean {
  return sectionMemory(memory, section).branches[branch] === true;
}

export function withValue(
  memory: ProductMemory,
  section: string,
  value: string | null,
): ProductMemory {
  return { ...memory, [section]: { ...sectionMemory(memory, section), value } };
}

export function withBranch(
  memory: ProductMemory,
  section: string,
  branch: string,
  open: boolean,
): ProductMemory {
  const held = sectionMemory(memory, section);
  return { ...memory, [section]: { ...held, branches: { ...held.branches, [branch]: open } } };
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
