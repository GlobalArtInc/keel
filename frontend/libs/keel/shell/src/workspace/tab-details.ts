import { Injectable, inject, linkedSignal } from '@angular/core';
import { KeelBoot } from '@globalart/keel/client';
import type { BootMenuGroup, BootMenuItem, Choice } from '@globalart/keel/meta';
import type { WorkspaceListState } from '@globalart/keel/renderer';
import { NARROW_ALL, NARROW_DEFAULT, namesOf, parseNarrow } from '../layout/product-narrow';
import { growingItems, itemLeaves, sectionOf, type Translate } from '../layout/sidebar';

const NARROW_DEFAULT_KEY = 'keel.shell.menu.narrow_default';
const NARROW_ALL_KEY = 'keel.shell.menu.narrow_all';
const SEARCH_PARAM = 'search';

export interface TraitSource {
  func: string;
  query: Record<string, unknown>;
  list: WorkspaceListState | null;
}

export interface TraitWords {
  menu: readonly BootMenuGroup[];
  translate: Translate;
  names: KeelChoiceNames;
}

export interface SwitcherChoice {
  func: string;
  value: string;
}

function choiceKey(func: string, value: string): string {
  return `${func}|${value}`;
}

@Injectable({ providedIn: 'root' })
export class KeelChoiceNames {
  private readonly boot = inject(KeelBoot);
  private readonly held = linkedSignal<string | null, ReadonlyMap<string, string>>({
    source: () => this.boot.principal()?.id ?? null,
    computation: () => new Map(),
  });

  of({ func, value }: SwitcherChoice): string | null {
    return this.held().get(choiceKey(func, value)) ?? null;
  }

  learn(func: string, choices: readonly Choice[]): void {
    const held = this.held();
    const fresh = choices.filter(
      (choice) => held.get(choiceKey(func, choice.value)) !== choice.label,
    );
    if (fresh.length > 0) {
      this.held.set(
        new Map([
          ...held,
          ...fresh.map((choice) => [choiceKey(func, choice.value), choice.label] as const),
        ]),
      );
    }
  }
}

function textOf(value: unknown): string | null {
  return typeof value === 'string' && value !== '' ? value : null;
}

export function switcherChoiceOf(
  menu: readonly BootMenuGroup[],
  { func, query }: TraitSource,
): SwitcherChoice | null {
  const switcher = sectionOf(menu, func)?.switcher ?? null;
  const value = switcher === null ? null : textOf(query[switcher.param]);
  return switcher === null || value === null ? null : { func: switcher.func, value };
}

function takesNarrow(section: BootMenuItem, func: string): boolean {
  const children = section.children ?? [];
  return (
    itemLeaves(children).some((leaf) => leaf.func === func && leaf.narrowed === true) ||
    growingItems(children).some(
      (branch) => branch.growth.to === func && branch.growth.narrowed === true,
    )
  );
}

function narrowTrait({ func, query }: TraitSource, words: TraitWords): string | null {
  const section = sectionOf(words.menu, func);
  const narrow = section?.switcher?.narrow ?? null;
  if (section === null || narrow === null) {
    return null;
  }
  const held = parseNarrow(query[narrow.param]);
  if (held === null && !takesNarrow(section, func)) {
    return null;
  }
  const value = held ?? NARROW_DEFAULT;
  if (value === NARROW_DEFAULT) {
    return words.translate(NARROW_DEFAULT_KEY);
  }
  if (value === NARROW_ALL) {
    return words.translate(NARROW_ALL_KEY);
  }
  const [first, ...rest] = namesOf(value);
  return rest.length === 0 ? first : `${first} +${rest.length}`;
}

function searchTrait({ query, list }: TraitSource): string | null {
  const search = textOf(list === null ? query[SEARCH_PARAM] : list.search);
  return search === null ? null : `\u201c${search}\u201d`;
}

function filterTrait({ list }: TraitSource): string | null {
  const value = list?.filters[0]?.value;
  return textOf(Array.isArray(value) ? value.join(', ') : value);
}

export function traitsOf(source: TraitSource, words: TraitWords): (string | null)[] {
  const choice = switcherChoiceOf(words.menu, source);
  return [
    narrowTrait(source, words),
    choice === null ? null : words.names.of(choice),
    searchTrait(source),
    filterTrait(source),
  ];
}
