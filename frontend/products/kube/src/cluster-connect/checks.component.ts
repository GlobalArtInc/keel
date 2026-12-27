import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { EMPTY_VALUE } from '@globalart/keel/renderer';
import { PhxLoaderComponent } from '@globalart/phoenix-ui';
import { KEYS, resultText, toneOf, type CheckLine } from './connect';

@Component({
  selector: 'keel-kube-checks',
  imports: [PhxLoaderComponent],
  template: `
    <table class="checks" aria-live="polite" [attr.aria-busy]="busy() ? 'true' : null">
      <thead>
        <tr>
          <th scope="col">{{ whatLabel() }}</th>
          <th scope="col">{{ resultLabel() }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of rows(); track row.id) {
          <tr [attr.data-check]="row.id" [attr.data-result]="row.result">
            <td>{{ row.label }}</td>
            <td>
              <span class="state">
                @if (busy()) {
                  <phx-loader [size]="16" />
                  <span>{{ checkingLabel() }}</span>
                } @else {
                  @if (row.tone; as tone) {
                    <span class="dot" aria-hidden="true" [attr.data-tone]="tone"></span>
                  }
                  <span>{{ row.text }}</span>
                }
              </span>
            </td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .checks {
      width: 100%;
      border-collapse: collapse;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    th,
    td {
      padding: 10px 12px 10px 0;
      text-align: left;
      vertical-align: top;
      border-bottom: 1px solid var(--phx-line);
    }
    th {
      font-weight: 400;
      color: var(--phx-ink-muted);
    }
    .state {
      display: flex;
      gap: 8px;
      align-items: flex-start;
    }
    .dot {
      flex-shrink: 0;
      width: 8px;
      height: 8px;
      margin-top: 5px;
      border-radius: var(--phx-radius-full);
      background-color: var(--phx-ink-faint);
    }
    .dot[data-tone='success'] {
      background-color: var(--phx-success);
    }
    .dot[data-tone='warning'] {
      background-color: var(--phx-warning);
    }
    .dot[data-tone='danger'] {
      background-color: var(--phx-danger);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChecksComponent {
  readonly lines = input.required<readonly CheckLine[]>();
  readonly busy = input.required<boolean>();

  private readonly i18n = inject(KeelI18n);

  protected readonly whatLabel = computed(() => this.i18n.t(KEYS.what));
  protected readonly resultLabel = computed(() => this.i18n.t(KEYS.result));
  protected readonly checkingLabel = computed(() => this.i18n.t(KEYS.checking));
  protected readonly rows = computed(() =>
    this.lines().map(({ id, label, labelParams, result }) => ({
      id,
      label: this.i18n.t(label, labelParams),
      result: result?.result ?? null,
      tone: result === null ? null : toneOf(result),
      text:
        result === null
          ? EMPTY_VALUE
          : resultText(result, (key, params) => this.i18n.t(key, params)),
    })),
  );
}
