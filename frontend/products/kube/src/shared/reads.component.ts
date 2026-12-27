import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxFormRowComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
} from '@globalart/phoenix-ui';
import {
  PICKER_KEYS,
  READS_KEYS,
  limitedChoices,
  readCount,
  type NamespaceChoice,
  type ReadMode,
} from './namespaces';
import { KubeNamespacesComponent } from './namespaces.component';

@Component({
  selector: 'keel-kube-reads',
  imports: [
    ReactiveFormsModule,
    KubeNamespacesComponent,
    PhxFormRowComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
  ],
  template: `
    <phx-form-row [label]="t(keys.namespaces)" data-field="read-mode">
      <div class="cell">
        <phx-radio-group [formControl]="modeControl()" [label]="t(keys.namespaces)">
          <div data-choice="all"><phx-radio value="all" [label]="t(keys.all)" /></div>
          <div data-choice="only"><phx-radio value="only" [label]="t(keys.only)" /></div>
          <div data-choice="except"><phx-radio value="except" [label]="t(keys.except)" /></div>
        </phx-radio-group>
        <p class="help">{{ t(edited() ? keys.editHint : keys.connectHint) }}</p>
      </div>
    </phx-form-row>
    @if (mode() !== 'all') {
      <phx-form-row
        [label]="t(mode() === 'only' ? keys.read : keys.leaveOut)"
        required
        data-field="reads"
      >
        <div class="cell">
          <keel-kube-namespaces
            [formControl]="namesControl()"
            [label]="t(mode() === 'only' ? keys.read : keys.leaveOut)"
            [choices]="shown()"
            [busy]="busy()"
            [reason]="limit() === null ? reason() : null"
            [error]="error()"
            [addable]="limit() === null"
            [partial]="incomplete()"
            [total]="limit() === null ? total() : null"
            [picking]="mode() === 'only' ? 'chosen' : 'left'"
            [absentKey]="limit() === null ? picker.missing : picker.outside"
            (sought)="sought.emit($event)"
          />
          <p class="help">{{ t(mode() === 'only' ? keys.onlyHint : keys.exceptHint) }}</p>
          @if (edited()) {
            <p class="summary">
              @if (count(); as counted) {
                <span class="counted">
                  {{ t(keys.count, { read: counted.read, total: counted.total }) }}
                </span>
                @if (counted.rest > 0) {
                  <span class="removed">&ngsp;{{ t(keys.removed, { rest: counted.rest }) }}</span>
                }
              }
              <span class="rights">&ngsp;{{ t(keys.rights) }}</span>
            </p>
          }
        </div>
      </phx-form-row>
    }
  `,
  styleUrls: ['./form.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      min-width: 0;
    }
    phx-radio-group {
      gap: 8px;
      min-width: 0;
      padding-block: calc((var(--phx-control-height) - 18px) / 2);
    }
    .summary {
      grid-column: 1 / -1;
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeReadsComponent {
  readonly modeControl = input.required<FormControl<ReadMode>>();
  readonly namesControl = input.required<FormControl<string[]>>();
  readonly mode = input.required<ReadMode>();
  readonly chosen = input.required<readonly string[]>();
  readonly choices = input.required<readonly NamespaceChoice[] | null>();
  readonly limit = input<readonly string[] | null>(null);
  readonly busy = input(false);
  readonly reason = input<string | null>(null);
  readonly error = input<string | null>(null);
  readonly partial = input(false);
  readonly total = input<number | null>(null);
  readonly edited = input(false);

  readonly sought = output<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = READS_KEYS;
  protected readonly picker = PICKER_KEYS;

  readonly shown = computed(() => {
    const limit = this.limit();
    return limit === null ? this.choices() : limitedChoices(this.choices(), limit);
  });
  readonly incomplete = computed(() => this.limit() === null && this.partial());
  readonly count = computed(() =>
    readCount({
      mode: this.mode(),
      chosen: this.chosen(),
      choices: this.shown(),
      total: this.total(),
      partial: this.incomplete(),
    }),
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
