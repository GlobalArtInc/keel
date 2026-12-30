import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxClipboardComponent } from '@globalart/phoenix-ui';
import { KEYS, isLong, splitName, type MailRecord } from './mail-domain';
import { MailValueComponent } from './mail-value.component';

@Component({
  selector: 'panel-mail-record',
  imports: [MailValueComponent, PhxClipboardComponent],
  template: `
    <div class="record" [class.record--priority]="hasPriority()">
      <div class="record__type">
        <span class="record__label">{{ t(keys.type) }}</span>
        <span class="record__text">{{ record().type }}</span>
      </div>
      <div class="record__name">
        <span class="record__label">{{ t(keys.name) }}</span>
        <span class="record__row">
          <span class="record__text"
            >{{ name().head }}<wbr /><span class="record__tail">{{ name().tail }}</span></span
          >
          <phx-clipboard [text]="record().name" />
        </span>
      </div>
      @if (hasPriority()) {
        <div class="record__priority">
          <span class="record__label">{{ t(keys.priority) }}</span>
          <span class="record__text">{{ record().priority }}</span>
        </div>
      }
      <div class="record__value">
        <span class="record__label">{{ t(keys.value) }}</span>
        <span class="record__row">
          <span class="record__text" [class.record__text--long]="long()">
            <panel-mail-value [value]="record().value" />
          </span>
          <phx-clipboard [text]="record().value" />
        </span>
      </div>
    </div>
    @if (long()) {
      <p class="record__whole">{{ t(keys.whole) }}</p>
    }
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .record {
      display: grid;
      grid-template-columns: 64px minmax(0, 2fr) minmax(0, 3fr);
      gap: 0 16px;
      padding: 10px 8px 10px 16px;
      border-radius: var(--phx-radius-medium);
      background-color: var(--phx-selected);
    }
    .record--priority {
      grid-template-columns: 64px minmax(0, 2fr) 90px minmax(0, 3fr);
    }
    .record__label {
      display: block;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .record__row {
      display: flex;
      align-items: flex-start;
      gap: 4px;
    }
    .record__text {
      display: block;
      min-width: 0;
      padding-top: 6px;
      font: var(--phx-mono-14);
      color: var(--phx-ink);
      overflow-wrap: anywhere;
    }
    .record__text--long {
      display: -webkit-box;
      overflow: hidden;
      -webkit-box-orient: vertical;
      -webkit-line-clamp: 2;
    }
    .record__tail {
      color: var(--phx-ink-muted);
    }
    .record__row phx-clipboard {
      flex: none;
    }
    .record__whole {
      margin: 8px 0 0;
      color: var(--phx-ink-muted);
    }
    @media (max-width: 640px) {
      .record,
      .record--priority {
        grid-template-columns: 80px minmax(0, 1fr);
        gap: 8px;
        padding: 12px 6px 12px 12px;
      }
      .record > div {
        grid-column: 1 / -1;
      }
      .record--priority > .record__type {
        grid-column: 1;
      }
      .record--priority > .record__priority {
        grid-column: 2;
        grid-row: 1;
      }
      .record__row .record__text {
        flex: 1 1 auto;
      }
      .record__text--long {
        -webkit-line-clamp: 3;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MailRecordComponent {
  readonly record = input.required<MailRecord>();
  readonly domain = input.required<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = KEYS;
  protected readonly name = computed(() => splitName(this.record().name, this.domain()));
  protected readonly long = computed(() => isLong(this.record().value));
  protected readonly hasPriority = computed(() => {
    const priority = this.record().priority;
    return priority !== null && priority !== undefined;
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
