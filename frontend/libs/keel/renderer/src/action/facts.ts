import { untracked } from '@angular/core';
import type { Router } from '@angular/router';
import type { KeelI18n } from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';
import { entityPrefix, type Action, type Descriptor } from '@globalart/keel/meta';
import { DONE_KEY } from '../messages';
import type { ScreenTarget } from '../navigation';

export type Facts = Record<string, string | number>;

export const FACTS_STATE = 'keelFacts';

const PLACEHOLDERS = /\{[A-Za-z_][A-Za-z0-9_]*\}/g;

function isFact(entry: [string, unknown]): entry is [string, string | number] {
  const value = entry[1];
  return typeof value === 'number' || (typeof value === 'string' && value !== '');
}

export function factsOf(data: unknown): Facts {
  return isObject(data) ? Object.fromEntries(Object.entries(data).filter(isFact)) : {};
}

export function actionIdOf(func: string): string {
  return func.slice(func.lastIndexOf('.') + 1);
}

export function confirmKeyOf(func: string, action: string): string {
  return `${entityPrefix(func)}.confirm.${action}`;
}

function placeholdersOf(i18n: KeelI18n, key: string): string[] {
  return (i18n.t(key).match(PLACEHOLDERS) ?? []).map((placeholder) => placeholder.slice(1, -1));
}

export function withFacts(i18n: KeelI18n, target: ScreenTarget, data: unknown): ScreenTarget {
  const key = `${confirmKeyOf(target.screen, actionIdOf(target.screen))}_known`;
  if (!i18n.has(key)) {
    return target;
  }
  const named = placeholdersOf(i18n, key);
  const facts = Object.fromEntries(
    Object.entries(factsOf(data)).filter(([name]) => named.includes(name)),
  );
  if (Object.keys(facts).length === 0) {
    return target;
  }
  const held = { screen: target.screen, facts };
  return { ...target, state: { ...target.state, [FACTS_STATE]: held } };
}

export function passedFacts(router: Router, screen: string): Facts {
  const navigation = router.getCurrentNavigation() ?? untracked(router.lastSuccessfulNavigation);
  const held: unknown = navigation?.extras.state?.[FACTS_STATE];
  return isObject(held) && held['screen'] === screen ? factsOf(held['facts']) : {};
}

export function filledText(
  i18n: KeelI18n,
  key: string,
  params: Record<string, unknown>,
): string | null {
  if (!i18n.has(key)) {
    return null;
  }
  const filled = placeholdersOf(i18n, key).every(
    (name) => Object.hasOwn(params, name) && params[name] !== '',
  );
  return filled ? i18n.t(key, params) : null;
}

export function doneTextOf(
  i18n: KeelI18n,
  func: string,
  action: string,
  data: unknown,
): string | null {
  return filledText(i18n, `${entityPrefix(func)}.done.${action}`, factsOf(data));
}

export function ownDoneText(i18n: KeelI18n, func: string, data: unknown): string | null {
  return doneTextOf(i18n, func, actionIdOf(func), data);
}

export function successText(
  i18n: KeelI18n,
  descriptor: Descriptor,
  action: Action,
  label: string,
  data: unknown,
): string {
  return doneTextOf(i18n, descriptor.name, action.id, data) ?? i18n.t(DONE_KEY, { action: label });
}
