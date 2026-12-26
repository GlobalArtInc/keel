import { holds } from '@globalart/keel/forms';
import type { Column, Link } from '@globalart/keel/meta';
import {
  ROW_PLACEHOLDER,
  completeParams,
  isToken,
  type Row,
  type TokenScope,
} from '../action/runner';
import type { ScreenTarget } from '../navigation';
import { rowContext, type RowScope } from './actions';

export function hasAlternatives(column: Column): boolean {
  return column.links !== undefined && column.links.length > 0;
}

export function mayBePlain(column: Column): boolean {
  return (
    hasAlternatives(column) ||
    (column.type === 'link' &&
      Object.values(column.to?.params ?? {}).some(
        (value) => isToken(value) && value !== ROW_PLACEHOLDER,
      ))
  );
}

export function resolvedLink(link: Link, tokens: TokenScope): Link | null {
  const params = completeParams(link.params ?? {}, tokens);
  return params === null ? null : { screen: link.screen, params };
}

export function linkOf(column: Column, row: Row, scope: RowScope): Link | null {
  const context = rowContext(row, scope);
  for (const alternative of column.links ?? []) {
    if (holds(alternative.when, context, false)) {
      const screen = alternative.screen ?? null;
      return screen === null ? null : { screen, params: alternative.params ?? {} };
    }
  }
  return column.to ?? null;
}

export function screenTargetOf(link: Link): ScreenTarget {
  return { screen: link.screen, params: link.params ?? {} };
}

export function opensElsewhere(event: Event): boolean {
  if (!(event instanceof MouseEvent) && !(event instanceof KeyboardEvent)) {
    return false;
  }
  const away = event instanceof MouseEvent && event.button !== 0;
  return away || event.ctrlKey || event.metaKey || event.shiftKey;
}
