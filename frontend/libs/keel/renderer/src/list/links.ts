import { holds } from '@globalart/keel/forms';
import type { Column, Link } from '@globalart/keel/meta';
import type { Row } from '../action/runner';
import { rowContext, type RowScope } from './actions';

export function hasAlternatives(column: Column): boolean {
  return column.links !== undefined && column.links.length > 0;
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
