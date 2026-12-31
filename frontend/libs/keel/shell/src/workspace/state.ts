import type { WorkspaceListState } from '@globalart/keel/renderer';
import type { PhxClosedEntry, PhxColumnFilter, PhxSort, PhxTab } from '@globalart/phoenix-ui';
import { blocksOf } from './blocks';

export const WORKSPACE_VERSION = 2;
export const HOME_TAB_ID = 'home';
export const CLOSED_LIMIT = 10;

export interface WorkspaceClosedData {
  area: string | null;
  listed: boolean;
  lists: Record<string, WorkspaceListState>;
}

export interface WorkspaceTabData {
  url: string;
  func: string | null;
  lastActive: number;
  opener?: string;
  failed?: boolean;
  provisional?: 'loading' | 'title';
  closed?: WorkspaceClosedData;
}

export interface WorkspaceTab extends PhxTab {
  data: WorkspaceTabData;
}

export interface WorkspaceState {
  v: typeof WORKSPACE_VERSION;
  tabs: WorkspaceTab[];
  active: string | null;
  lists: Record<string, WorkspaceListState>;
  closed?: PhxClosedEntry[];
}

interface TabMove {
  from: string;
  tab: WorkspaceTab;
}

interface StoredState extends Omit<WorkspaceState, 'v'> {
  v: 1 | typeof WORKSPACE_VERSION;
}

export function emptyState(): WorkspaceState {
  return { v: WORKSPACE_VERSION, tabs: [], active: null, lists: {} };
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isSort(value: unknown): value is PhxSort {
  return (
    isRecord(value) &&
    typeof value['key'] === 'string' &&
    (value['dir'] === 'asc' || value['dir'] === 'desc')
  );
}

function isFilter(value: unknown): value is PhxColumnFilter {
  const filterValue = isRecord(value) ? value['value'] : undefined;
  return (
    isRecord(value) &&
    typeof value['key'] === 'string' &&
    (typeof filterValue === 'string' ||
      (Array.isArray(filterValue) && filterValue.every((item) => typeof item === 'string')))
  );
}

function isListState(value: unknown): value is WorkspaceListState {
  return (
    isRecord(value) &&
    typeof value['search'] === 'string' &&
    typeof value['page'] === 'number' &&
    (value['sort'] === null || isSort(value['sort'])) &&
    Array.isArray(value['filters']) &&
    value['filters'].every(isFilter)
  );
}

export function isTabData(value: unknown): value is WorkspaceTabData {
  return (
    isRecord(value) &&
    typeof value['url'] === 'string' &&
    (value['func'] === null || typeof value['func'] === 'string') &&
    typeof value['lastActive'] === 'number' &&
    (value['opener'] === undefined || typeof value['opener'] === 'string')
  );
}

export function isWorkspaceTab(value: unknown): value is WorkspaceTab {
  return (
    isRecord(value) &&
    typeof value['id'] === 'string' &&
    typeof value['label'] === 'string' &&
    (value['pinned'] === undefined || typeof value['pinned'] === 'boolean') &&
    (value['fixed'] === undefined || typeof value['fixed'] === 'boolean') &&
    (value['parent'] === undefined || typeof value['parent'] === 'string') &&
    (value['group'] === undefined || typeof value['group'] === 'string') &&
    isTabData(value['data'])
  );
}

function isClosedData(value: unknown): value is WorkspaceClosedData {
  return (
    isRecord(value) &&
    (value['area'] === null || typeof value['area'] === 'string') &&
    typeof value['listed'] === 'boolean' &&
    isRecord(value['lists']) &&
    Object.values(value['lists']).every(isListState)
  );
}

export function isClosedEntry(value: unknown): value is PhxClosedEntry {
  if (!isRecord(value) || (value['before'] !== null && typeof value['before'] !== 'string')) {
    return false;
  }
  const tab = value['tab'];
  return isWorkspaceTab(tab) && tab.data.func !== null && isClosedData(tab.data.closed);
}

function parseClosed(value: unknown): PhxClosedEntry[] {
  const entries = new Map<string, PhxClosedEntry>();
  for (const entry of Array.isArray(value) ? value.filter(isClosedEntry) : []) {
    if (!entries.has(entry.tab.id)) {
      entries.set(entry.tab.id, entry);
    }
  }
  return [...entries.values()].slice(0, CLOSED_LIMIT);
}

function isStoredState(value: unknown): value is StoredState {
  return (
    isRecord(value) &&
    (value['v'] === 1 || value['v'] === WORKSPACE_VERSION) &&
    Array.isArray(value['tabs']) &&
    value['tabs'].every(isWorkspaceTab) &&
    new Set(value['tabs'].map((tab) => tab.id)).size === value['tabs'].length &&
    (value['active'] === null || typeof value['active'] === 'string') &&
    isRecord(value['lists']) &&
    Object.values(value['lists']).every(isListState)
  );
}

function withoutParent(tab: WorkspaceTab): WorkspaceTab {
  const rest = { ...tab };
  delete rest.parent;
  return rest;
}

function childrenByOpener(tabs: readonly WorkspaceTab[]): Map<string, WorkspaceTab> {
  const parents = new Set(tabs.filter((tab) => !tab.pinned).map((tab) => tab.id));
  const children = new Map<string, WorkspaceTab>();
  for (const tab of tabs) {
    const opener = tab.data.opener;
    if (tab.parent === undefined || tab.pinned || opener === undefined || !parents.has(opener)) {
      continue;
    }
    const rival = children.get(opener);
    if (rival === undefined || rival.data.lastActive < tab.data.lastActive) {
      children.set(opener, tab);
    }
  }
  return children;
}

function joinedBlocks(tabs: readonly WorkspaceTab[]): WorkspaceTab[] {
  const children = childrenByOpener(tabs);
  const joining = new Set(children.values());
  const placed = new Map<string, WorkspaceTab>();
  for (const root of tabs.filter((tab) => !joining.has(tab))) {
    const chain = [root];
    for (let next = children.get(root.id); next !== undefined; next = children.get(next.id)) {
      chain.push(next);
    }
    const group = chain.length > 1 ? { group: root.id } : {};
    for (const tab of chain) {
      placed.set(tab.id, { ...withoutParent(tab), ...group });
    }
  }
  for (const tab of tabs.filter((item) => !placed.has(item.id))) {
    placed.set(tab.id, withoutParent(tab));
  }
  return [...placed.values()];
}

function withAnchors(tabs: readonly WorkspaceTab[]): WorkspaceTab[] {
  return blocksOf(tabs).flatMap((block) =>
    block.map((tab, index) => {
      const bare = { ...tab };
      delete bare.fixed;
      delete bare.pinned;
      if (tab.id === HOME_TAB_ID) {
        return { ...bare, fixed: true };
      }
      return index === 0 && tab.pinned === true ? { ...bare, pinned: true } : bare;
    }),
  );
}

export function tabOfListKey(key: string): string {
  return key.slice(0, key.lastIndexOf('|'));
}

export function renamedState(
  state: WorkspaceState,
  renamed: (tab: WorkspaceTab) => WorkspaceTab,
): WorkspaceState {
  const moves = state.tabs.map((tab) => ({ from: tab.id, tab: renamed(tab) }));
  const names = new Map(
    moves.flatMap(({ from, tab }) => (from === tab.id ? [] : [[from, tab.id] as const])),
  );
  if (names.size === 0) {
    return state;
  }
  const winners = new Map<string, TabMove>();
  for (const move of moves) {
    const rival = winners.get(move.tab.id);
    if (rival === undefined || rival.tab.data.lastActive < move.tab.data.lastActive) {
      winners.set(move.tab.id, move);
    }
  }
  const kept = moves.filter((move) => winners.get(move.tab.id) === move);
  const sources = new Set(kept.map((move) => move.from));
  const lost = new Set(moves.filter((move) => !sources.has(move.from)).map((move) => move.from));
  const name = (id: string): string => names.get(id) ?? id;
  return {
    ...state,
    tabs: kept.map(({ tab }) => ({
      ...tab,
      ...(tab.group === undefined ? {} : { group: name(tab.group) }),
      data:
        tab.data.opener === undefined ? tab.data : { ...tab.data, opener: name(tab.data.opener) },
    })),
    lists: Object.fromEntries(
      Object.entries(state.lists)
        .filter(([key]) => !lost.has(tabOfListKey(key)))
        .map(([key, list]) => {
          const tab = tabOfListKey(key);
          return [`${name(tab)}${key.slice(tab.length)}`, list];
        }),
    ),
  };
}

function parseJson(raw: string): unknown {
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export function parseState(raw: string | null): WorkspaceState {
  const value = raw === null ? null : parseJson(raw);
  if (!isStoredState(value)) {
    return emptyState();
  }
  const { closed, ...state } = value;
  const kept = parseClosed(closed);
  return {
    ...state,
    v: WORKSPACE_VERSION,
    tabs: withAnchors(value.v === WORKSPACE_VERSION ? value.tabs : joinedBlocks(value.tabs)),
    ...(kept.length === 0 ? {} : { closed: kept }),
  };
}
