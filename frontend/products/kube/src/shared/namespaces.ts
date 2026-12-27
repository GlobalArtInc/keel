import { signal } from '@angular/core';
import type { KeelClient } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { ask } from '../cluster-connect/connect';
import { callErrorOf } from './call';

export const NAMESPACE_OPTIONS = 'kube.namespace.options';
export const NAMESPACE_LIMIT = 1000;
export const SEARCH_DEBOUNCE_MS = 300;

const NAMESPACE_NAME = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;
const PASTED_PREFIX = 'namespace/';
const PICKER = 'kube.cluster.picker';
const READS = 'kube.cluster.reads';

export const PICKER_KEYS = {
  find: `${PICKER}.find`,
  system: `${PICKER}.system`,
  missing: `${PICKER}.missing`,
  outside: `${PICKER}.outside`,
  none: `${PICKER}.none`,
  selectAll: `${PICKER}.selectAll`,
  add: `${PICKER}.add`,
  clear: `${PICKER}.clear`,
  chosen: `${PICKER}.chosen`,
  chosenOf: `${PICKER}.chosenOf`,
  left: `${PICKER}.left`,
  leftOf: `${PICKER}.leftOf`,
} as const;

export const READS_KEYS = {
  title: `${READS}.title`,
  namespaces: `${READS}.namespaces`,
  all: `${READS}.all`,
  only: `${READS}.only`,
  except: `${READS}.except`,
  read: `${READS}.read`,
  leaveOut: `${READS}.leaveOut`,
  editHint: `${READS}.editHint`,
  connectHint: `${READS}.connectHint`,
  onlyHint: `${READS}.onlyHint`,
  exceptHint: `${READS}.exceptHint`,
  count: `${READS}.count`,
  removed: `${READS}.removed`,
  rights: `${READS}.rights`,
  pods: `${READS}.pods`,
  unread: `${READS}.unread`,
  unlisted: `${READS}.unlisted`,
} as const;

export type ReadMode = 'all' | 'only' | 'except';

export interface Reads {
  mode: ReadMode;
  namespaces: string[];
}

export interface FoundNamespace {
  name: string;
  system: boolean;
  pods: number | null;
}

export interface NamespaceChoice {
  name: string;
  system: boolean;
  note: string;
}

export interface NamespaceOption {
  value: string;
  label: string;
  hint?: string | null;
  tag?: string | null;
}

export interface NamespaceOptions {
  data: NamespaceOption[];
  more: boolean;
  total?: number | null;
}

export interface PickerState {
  choices: readonly NamespaceChoice[];
  value: readonly string[];
  pinned: readonly string[];
  query: string;
  partial: boolean;
  addable: boolean;
}

export interface PickerRow extends NamespaceChoice {
  kind: 'name' | 'add';
  selected: boolean;
  absent: boolean;
}

export interface ReadState {
  mode: ReadMode;
  chosen: readonly string[];
  choices: readonly NamespaceChoice[] | null;
  total: number | null;
  partial: boolean;
}

export interface ReadCount {
  read: number;
  total: number;
  rest: number;
}

function byName(left: { name: string }, right: { name: string }): number {
  if (left.name === right.name) {
    return 0;
  }
  return left.name < right.name ? -1 : 1;
}

export function isNamespaceName(text: string): boolean {
  return NAMESPACE_NAME.test(text);
}

export function pastedNames(text: string): string[] {
  const names = text
    .split(/[\s,;]+/)
    .map((part) => (part.startsWith(PASTED_PREFIX) ? part.slice(PASTED_PREFIX.length) : part))
    .filter((part) => part !== '');
  return [...new Set(names)];
}

export function isPastedList(text: string): boolean {
  const trimmed = text.trim();
  return trimmed.startsWith(PASTED_PREFIX) || /[\s,;]/.test(trimmed);
}

export function joinedNames(held: readonly string[], added: readonly string[]): string[] {
  return [...new Set([...held, ...added])];
}

export function pickerRows(state: PickerState): PickerRow[] {
  const selected = new Set(state.value);
  const pinned = new Set(state.pinned);
  const known = new Map<string, PickerRow>();
  for (const choice of state.choices) {
    const chosen = selected.has(choice.name);
    known.set(choice.name, { ...choice, kind: 'name', selected: chosen, absent: false });
  }
  for (const name of joinedNames(state.pinned, state.value)) {
    if (!known.has(name)) {
      known.set(name, {
        kind: 'name',
        name,
        system: false,
        note: '',
        selected: selected.has(name),
        absent: !state.partial,
      });
    }
  }
  const query = state.query.trim().toLowerCase();
  const matching = [...known.values()].filter((row) => row.name.includes(query)).sort(byName);
  const rows = [
    ...matching.filter((row) => pinned.has(row.name)),
    ...matching.filter((row) => !pinned.has(row.name)),
  ];
  if (state.addable && isNamespaceName(query) && !known.has(query)) {
    rows.push({
      kind: 'add',
      name: query,
      system: false,
      note: '',
      selected: false,
      absent: false,
    });
  }
  return rows;
}

export function choiceOfOption(option: NamespaceOption): NamespaceChoice {
  return { name: option.value, system: option.tag === 'system', note: option.hint ?? '' };
}

export function choicesOfFound(
  found: readonly FoundNamespace[],
  pods: (count: number) => string,
): NamespaceChoice[] {
  return found
    .map(({ name, system, pods: count }) => ({
      name,
      system,
      note: count === null ? '' : pods(count),
    }))
    .sort(byName);
}

export function limitedChoices(
  choices: readonly NamespaceChoice[] | null,
  limit: readonly string[],
): NamespaceChoice[] {
  const known = new Map((choices ?? []).map((choice) => [choice.name, choice]));
  return [...limit]
    .map((name) => known.get(name) ?? { name, system: false, note: '' })
    .sort(byName);
}

export function readCount(state: ReadState): ReadCount | null {
  const { mode, chosen, choices, total, partial } = state;
  if (mode === 'all' || choices === null || total === null) {
    return null;
  }
  const names = new Set(choices.map((choice) => choice.name));
  const counted = partial ? chosen.length : chosen.filter((name) => names.has(name)).length;
  const available = partial ? total : names.size;
  const read = mode === 'only' ? counted : Math.max(available - counted, 0);
  return { read, total, rest: Math.max(total - read, 0) };
}

export function readsOf(mode: ReadMode, names: readonly string[]): Reads {
  return { mode, namespaces: mode === 'all' ? [] : [...names] };
}

export function sameReads(left: Reads, right: Reads): boolean {
  return (
    left.mode === right.mode &&
    JSON.stringify([...left.namespaces].sort()) === JSON.stringify([...right.namespaces].sort())
  );
}

export function completeReads(reads: Reads): boolean {
  return reads.mode === 'all' || reads.namespaces.length > 0;
}

export class KubeNamespaceList {
  private readonly heldChoices = signal<NamespaceChoice[] | null>(null);
  private readonly heldBusy = signal(false);
  private readonly heldFailure = signal<CallError | null>(null);
  private readonly heldPartial = signal(false);
  private readonly heldTotal = signal<number | null>(null);
  private asked = false;
  private sequence = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;

  readonly choices = this.heldChoices.asReadonly();
  readonly busy = this.heldBusy.asReadonly();
  readonly failure = this.heldFailure.asReadonly();
  readonly partial = this.heldPartial.asReadonly();
  readonly total = this.heldTotal.asReadonly();

  constructor(
    private readonly client: KeelClient,
    private readonly cluster: string,
    private readonly everywhere = true,
  ) {}

  ensure(): void {
    if (!this.asked) {
      this.asked = true;
      void this.load('');
    }
  }

  seek(search: string): void {
    if (!this.partial()) {
      return;
    }
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.load(search.trim()), SEARCH_DEBOUNCE_MS);
  }

  destroy(): void {
    clearTimeout(this.timer);
    this.sequence += 1;
  }

  private async load(search: string): Promise<void> {
    const sequence = ++this.sequence;
    const first = this.heldChoices() === null;
    this.heldBusy.set(true);
    this.heldFailure.set(null);
    try {
      const answer = await ask<NamespaceOptions>(this.client, NAMESPACE_OPTIONS, {
        scope: { cluster: this.cluster, ...(this.everywhere && { all: true }) },
        limit: NAMESPACE_LIMIT,
        ...(search === '' ? {} : { search }),
      });
      if (sequence !== this.sequence) {
        return;
      }
      this.heldChoices.set(answer.data.map(choiceOfOption));
      if (first) {
        this.heldPartial.set(answer.more);
        this.heldTotal.set(answer.total ?? (answer.more ? null : answer.data.length));
      }
    } catch (error: unknown) {
      if (sequence === this.sequence) {
        this.heldFailure.set(callErrorOf(error));
      }
    } finally {
      if (sequence === this.sequence) {
        this.heldBusy.set(false);
      }
    }
  }
}
