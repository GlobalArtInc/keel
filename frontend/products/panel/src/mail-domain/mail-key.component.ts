import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KEYS, type ShownKey } from './mail-domain';

@Component({
  selector: 'panel-mail-key',
  template: `
    @if (shown().details; as key) {
      <dl>
        <div data-field="state">
          <dt>{{ t(keys.keyState) }}</dt>
          <dd>
            <span class="state" [attr.data-tone]="shown().tone">{{ t(shown().word) }}</span>
          </dd>
        </div>
        <div data-field="selector">
          <dt>{{ t(keys.keyName) }}</dt>
          <dd class="mono">{{ key.selector }}</dd>
        </div>
        @if (key.signingAt) {
          <div data-field="since">
            <dt>{{ t(keys.keySince) }}</dt>
            <dd>{{ dates.format(key.signingAt) }}</dd>
          </div>
        }
        <div data-field="kind">
          <dt>{{ t(keys.keyKind) }}</dt>
          <dd>{{ key.kind }}</dd>
        </div>
      </dl>
    } @else {
      <p>
        <span class="state" [attr.data-tone]="shown().tone">{{ t(shown().word) }}</span>
      </p>
      @if (shown().waiting) {
        <p class="hint">{{ t(keys.keyWaiting) }}</p>
      }
    }
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    dl {
      display: grid;
      grid-template-columns: repeat(4, minmax(0, 1fr));
      gap: 16px;
      margin: 0;
    }
    dt {
      color: var(--phx-ink-muted);
    }
    dd {
      margin: 0;
      overflow-wrap: anywhere;
    }
    p {
      margin: 0;
    }
    .mono {
      font: var(--phx-mono-14);
    }
    .state {
      display: inline-flex;
      align-items: flex-start;
      gap: 8px;
    }
    .state::before {
      flex: none;
      width: 8px;
      height: 8px;
      margin-top: calc(0.5lh - 4px);
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .state[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .state[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .state[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .hint {
      margin-top: 8px;
      color: var(--phx-ink-muted);
    }
    @media (max-width: 640px) {
      dl {
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 12px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MailKeyComponent {
  readonly shown = input.required<ShownKey>();

  private readonly i18n = inject(KeelI18n);

  protected readonly dates = inject(KeelDates);
  protected readonly keys = KEYS;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
