import { Directive, TemplateRef, inject, input } from '@angular/core';
import type { PhxRowAction } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';

export interface KeelRowItem extends PhxRowAction<Row> {
  run: (row: Row) => void;
}

export interface KeelListCellContext {
  $implicit: unknown;
  row: Row;
}

export type KeelListCellText = (row: Row) => string;

@Directive({ selector: 'ng-template[keelListCell]' })
export class KeelListCellDirective {
  readonly key = input.required<string>({ alias: 'keelListCell' });
  readonly text = input<KeelListCellText | null>(null, { alias: 'keelListCellText' });
  readonly template = inject<TemplateRef<KeelListCellContext>>(TemplateRef);

  static ngTemplateContextGuard(
    _directive: KeelListCellDirective,
    context: unknown,
  ): context is KeelListCellContext {
    return context !== null;
  }
}

@Directive({ selector: 'ng-template[keelListEmpty]' })
export class KeelListEmptyDirective {
  readonly template = inject<TemplateRef<unknown>>(TemplateRef);
}

export function withRowItems(
  offered: readonly PhxRowAction<Row>[],
  items: readonly KeelRowItem[],
): PhxRowAction<Row>[] {
  const own = new Map(items.map((item) => [item.id, item]));
  const known = new Set(offered.map((action) => action.id));
  return [
    ...items.filter((item) => !known.has(item.id)),
    ...offered.map((action) => own.get(action.id) ?? action),
  ];
}
