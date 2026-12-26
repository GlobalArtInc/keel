import type { Descriptor, Link } from '@globalart/keel/meta';
import { completeParams, keyOf } from '../action/runner';
import type { ScreenTarget } from '../navigation';

export const SELECTED_PARAM = 'selected';
export const AT_PARAM = '_at';

export function selectionOf(params: Record<string, unknown>): string | null {
  const selected = params[SELECTED_PARAM];
  return typeof selected === 'string' && selected !== '' ? selected : null;
}

export function withoutSelection(params: Record<string, unknown>): Record<string, unknown> {
  const rest: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(params)) {
    if (name !== SELECTED_PARAM && name !== AT_PARAM) {
      rest[name] = value;
    }
  }
  return rest;
}

export function sameParams(a: Record<string, unknown>, b: Record<string, unknown>): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

export function rowTarget(
  descriptor: Descriptor,
  detail: Link,
  selected: string,
  screen: Record<string, unknown>,
): ScreenTarget | null {
  const key = keyOf(descriptor);
  const params = completeParams(detail.params ?? {}, { row: { [key]: selected }, key, screen });
  return params === null ? null : { screen: detail.screen, params };
}

export function detailOf(
  descriptor: Descriptor,
  selected: string | null,
  screen: Record<string, unknown>,
): ScreenTarget | null {
  const ui = descriptor.ui;
  const detail = ui?.layout === 'master-detail' ? (ui.detail ?? null) : null;
  return detail === null || selected === null
    ? null
    : rowTarget(descriptor, detail, selected, screen);
}
