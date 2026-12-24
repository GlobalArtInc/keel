import {
  ChangeDetectionStrategy,
  Component,
  computed,
  input,
  output,
  viewChild,
} from '@angular/core';
import type { BootWidget, CallError, Descriptor, Filter } from '@globalart/keel/meta';
import { KeelListComponent } from '@globalart/keel/renderer';

export const DEFAULT_WIDGET_LIMIT = 5;

export function limitOf(widget: BootWidget): number {
  const limit = widget.limit ?? null;
  return limit === null || limit <= 0 ? DEFAULT_WIDGET_LIMIT : limit;
}

@Component({
  selector: 'keel-home-list',
  imports: [KeelListComponent],
  template: `
    <keel-list
      [descriptor]="descriptor()"
      [compact]="limit()"
      [compactFilters]="filters()"
      [compactShow]="shown()"
      [compactOpen]="open()"
      [compactDot]="dotted()"
      (compactFailure)="failure.emit($event)"
    />
  `,
  host: { '[class.headerless]': 'headerless()' },
  styles: `
    :host {
      display: block;
    }

    :host(.headerless) ::ng-deep [role='rowgroup']:first-of-type:has([role='columnheader']) {
      display: none;
    }

    :host(.headerless) ::ng-deep keel-compact-table thead {
      display: none;
    }

    :host ::ng-deep .compact .cell_header[data-column='__action']::before {
      display: none;
    }

    :host ::ng-deep .compact .cards__header_sticky::before {
      display: none;
    }

    :host ::ng-deep .compact .sheet.sheet_appearance_sheet {
      --phx-table-row-height: 36px;
    }

    :host ::ng-deep .compact .sheet.sheet_appearance_sheet .row_header {
      --phx-table-row-height: 32px;
    }

    :host ::ng-deep .compact .sheet.sheet_appearance_sheet .row .cell:first-child {
      padding-left: 0;
    }

    :host ::ng-deep .compact .sheet.sheet_appearance_sheet .row .cell:last-child {
      padding-right: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeListComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly widget = input.required<BootWidget>();

  readonly failure = output<CallError | null>();

  private readonly list = viewChild(KeelListComponent);

  protected readonly headerless = computed(() => this.widget().headerless ?? false);
  protected readonly limit = computed(() => limitOf(this.widget()));
  protected readonly shown = computed<readonly string[]>(() => this.widget().columns ?? []);
  protected readonly open = computed(() => this.widget().row_action ?? null);
  protected readonly dotted = computed(() => this.headerless() && this.shown().length > 1);
  protected readonly filters = computed<readonly Filter[]>(
    () => this.widget().query?.filters ?? [],
  );

  refresh(): void {
    this.list()?.refresh();
  }
}
