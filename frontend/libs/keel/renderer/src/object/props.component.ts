import {
  ChangeDetectionStrategy,
  Component,
  booleanAttribute,
  computed,
  inject,
  input,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { lookup, type Descriptor } from '@globalart/keel/meta';
import {
  PhxProgressBarComponent,
  PhxPropComponent,
  PhxPropListComponent,
} from '@globalart/phoenix-ui';
import { EMPTY_VALUE, FALSE_KEY, TRUE_KEY } from '../messages';
import { objectRows, type ObjectRow, type ObjectValue } from './rows';

export interface PropRow {
  path: string;
  label: string;
  value: string;
  mono: boolean;
  items: string[] | null;
  meter: number | null;
  tone: string | null;
  blank: boolean;
  lines: boolean;
}

@Component({
  selector: 'keel-props',
  imports: [PhxPropListComponent, PhxPropComponent, PhxProgressBarComponent],
  template: `
    @if (lone(); as items) {
      <ul class="items lone" data-items>
        @for (item of items; track $index) {
          <li>{{ item }}</li>
        }
      </ul>
    } @else {
      <phx-prop-list>
        @for (row of props(); track row.path) {
          <phx-prop
            [label]="row.label"
            [value]="
              row.tone === null && !row.blank && row.items === null && !row.lines ? row.value : null
            "
            [mono]="row.mono"
            [stacked]="stacked() || row.lines"
            [strong]="stacked()"
            [attr.data-path]="row.path"
          >
            @if (row.tone !== null) {
              <span class="badge" [attr.data-tone]="row.tone">{{ row.value }}</span>
            }
            @if (row.blank) {
              <span class="blank">{{ row.value }}</span>
            }
            @if (row.lines) {
              <p class="lines" data-lines>{{ row.value.trim() }}</p>
            }
            @if (row.items !== null) {
              <ul class="items" data-items>
                @for (item of row.items; track $index) {
                  <li>{{ item }}</li>
                }
              </ul>
            }
            @if (row.meter !== null) {
              <phx-progress-bar
                class="meter"
                [value]="row.meter * 100"
                [max]="100"
                [label]="row.value"
              />
            }
          </phx-prop>
        }
      </phx-prop-list>
    }
  `,
  styles: `
    :host {
      display: block;
    }
    .badge {
      display: inline-block;
      padding: 0 8px;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      background-color: var(--phx-ground-deep);
      border-radius: var(--phx-radius-small);
    }
    .blank {
      color: var(--phx-ink-muted);
    }
    .badge[data-tone='success'] {
      background-color: var(--phx-success-soft-strong);
    }
    .badge[data-tone='warning'] {
      background-color: var(--phx-warning-soft-strong);
    }
    .badge[data-tone='danger'] {
      background-color: var(--phx-danger-soft-strong);
    }
    .badge[data-tone='info'] {
      background-color: var(--phx-info-soft-strong);
    }
    :host(.listed) .items {
      padding-block: 8px;
    }
    phx-prop ::ng-deep .value-text:has(> .items),
    phx-prop ::ng-deep .value-text:has(> .meter) {
      display: block;
      flex: 1 1 auto;
    }
    .items {
      padding: 0;
      margin: 0;
      list-style: none;
    }
    .items li {
      position: relative;
      padding-inline-start: 14px;
      white-space: normal;
      overflow-wrap: anywhere;
    }
    .items li::before {
      position: absolute;
      inset-inline-start: 2px;
      content: '\\2022';
      color: var(--phx-ink-muted);
    }
    .lines {
      margin: 0;
      white-space: pre-line;
      overflow-wrap: anywhere;
    }
    .lone {
      padding-top: 4px;
    }
    .meter {
      display: block;
      align-self: stretch;
      width: 100%;
      margin-top: 4px;
    }
  `,
  host: { '[class.listed]': 'listed()' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelPropsComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly data = input.required<unknown>();
  readonly bulleted = input(false);
  readonly listed = input(false, { transform: booleanAttribute });
  readonly stacked = input(false);

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  readonly rows = computed(() => objectRows(this.descriptor(), this.data()));
  readonly props = computed<PropRow[]>(() =>
    this.rows().map((row) => ({
      path: row.path,
      label: this.labelOf(row),
      value: this.valueOf(row.value),
      mono: row.value.kind === 'json',
      items: this.itemsOf(row.value),
      meter: row.meter,
      tone: row.tone,
      blank: row.value.kind === 'empty',
      lines: row.tone === null && row.value.kind === 'text' && row.value.text.trim().includes('\n'),
    })),
  );

  readonly lone = computed<string[] | null>(() => {
    const rows = this.props();
    return this.bulleted() && rows.length === 1 ? (rows[0]?.items ?? null) : null;
  });

  private itemsOf(value: ObjectValue): string[] | null {
    if (value.kind !== 'list') {
      return null;
    }
    return this.bulleted() || (this.listed() && value.items.length > 1) ? value.items : null;
  }

  private labelOf(row: ObjectRow): string {
    const messages = this.i18n.messages();
    return lookup(messages, row.columnKey) ?? lookup(messages, row.labelKey) ?? row.labelKey;
  }

  private valueOf(value: ObjectValue): string {
    switch (value.kind) {
      case 'empty':
        return EMPTY_VALUE;
      case 'text':
      case 'json':
        return value.text;
      case 'list':
        return value.items.join(', ');
      case 'enum':
        return lookup(this.i18n.messages(), value.labelKey) ?? value.value;
      case 'boolean':
        return this.i18n.t(value.value ? TRUE_KEY : FALSE_KEY);
      case 'datetime':
        return this.dates.format(value.value);
    }
  }
}
