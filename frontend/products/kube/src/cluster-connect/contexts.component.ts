import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxFieldErrorComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
} from '@globalart/phoenix-ui';
import type { ContextRow } from './connect';

@Component({
  selector: 'keel-kube-contexts',
  imports: [ReactiveFormsModule, PhxFieldErrorComponent, PhxRadioComponent, PhxRadioGroupComponent],
  template: `
    <phx-radio-group [formControl]="control()" [label]="label()">
      @for (row of rows(); track row.name; let index = $index) {
        <div class="context" [attr.data-context]="row.name">
          <phx-radio
            [value]="row.name"
            [label]="row.name"
            [disabled]="row.reasons.length > 0"
            [describedBy]="row.reasons.length ? 'kube-context-reasons-' + index : null"
          />
          @if (row.reasons.length) {
            <ul class="reasons" [id]="'kube-context-reasons-' + index">
              @for (reason of row.reasons; track reason) {
                <li>{{ t(reason) }}</li>
              }
            </ul>
          }
        </div>
      }
    </phx-radio-group>
    @if (error(); as text) {
      <phx-field-error [text]="text" />
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
    }
    .reasons {
      margin: 4px 0 0;
      padding-left: 28px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      list-style: none;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeContextsComponent {
  readonly control = input.required<FormControl<string>>();
  readonly rows = input.required<readonly ContextRow[]>();
  readonly label = input.required<string>();
  readonly error = input<string | null>(null);

  private readonly i18n = inject(KeelI18n);

  t(key: string): string {
    return this.i18n.t(key);
  }
}
