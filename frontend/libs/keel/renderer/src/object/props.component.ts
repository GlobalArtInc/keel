import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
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
  meter: number | null;
  tone: string | null;
}

@Component({
  selector: 'keel-props',
  imports: [PhxPropListComponent, PhxPropComponent, PhxProgressBarComponent],
  template: `
    <phx-prop-list>
      @for (row of props(); track row.path) {
        <phx-prop
          [label]="row.label"
          [value]="row.tone === null ? row.value : null"
          [mono]="row.mono"
          [attr.data-path]="row.path"
        >
          @if (row.tone !== null) {
            <span class="badge" [attr.data-tone]="row.tone">{{ row.value }}</span>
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
    phx-prop ::ng-deep .value-text:has(> .meter) {
      display: block;
      flex: 1 1 auto;
    }
    .meter {
      display: block;
      align-self: stretch;
      width: 100%;
      margin-top: 4px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelPropsComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly data = input.required<unknown>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  readonly rows = computed(() => objectRows(this.descriptor(), this.data()));
  readonly props = computed<PropRow[]>(() =>
    this.rows().map((row) => ({
      path: row.path,
      label: this.labelOf(row),
      value: this.valueOf(row.value),
      mono: row.value.kind === 'json',
      meter: row.meter,
      tone: row.tone,
    })),
  );

  private labelOf(row: ObjectRow): string {
    const messages = this.i18n.messages();
    return lookup(messages, row.labelKey) ?? lookup(messages, row.columnKey) ?? row.labelKey;
  }

  private valueOf(value: ObjectValue): string {
    switch (value.kind) {
      case 'empty':
        return EMPTY_VALUE;
      case 'text':
      case 'json':
        return value.text;
      case 'enum':
        return lookup(this.i18n.messages(), value.labelKey) ?? value.value;
      case 'boolean':
        return this.i18n.t(value.value ? TRUE_KEY : FALSE_KEY);
      case 'datetime':
        return this.dates.format(value.value);
    }
  }
}
