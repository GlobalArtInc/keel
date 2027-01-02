import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelI18n, type KeelClient } from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import { describeError } from '@globalart/keel/renderer';
import {
  PHX_MODAL_DATA,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxIconComponent,
  PhxInputComponent,
  PhxModalFooterComponent,
  PhxModalRef,
  PhxRadioComponent,
  PhxRadioGroupComponent,
} from '@globalart/phoenix-ui';
import { APP_REMOVE, KEYS, type AppRemoval, type RemovalKind } from './apps';
import { answerTo } from './show';

export interface RemoveData {
  client: KeelClient;
  id: string;
  app: string;
  domain: string;
  dnsRecord: boolean;
  kept: boolean;
  fixed: RemovalKind | null;
  removed: (removal: AppRemoval, withData: boolean) => void;
}

@Component({
  selector: 'panel-app-remove',
  imports: [
    ReactiveFormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxIconComponent,
    PhxInputComponent,
    PhxModalFooterComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
  ],
  template: `
    @if (data.fixed === null) {
      <phx-radio-group
        class="choices"
        [label]="t(keys.removeTitle)"
        [value]="choice()"
        (valueChange)="choose($event)"
      >
        <phx-radio class="choice keep" value="keep" [class.on]="!withData()">
          <span class="choice__name">{{ t(keys.removeKeep) }}</span>
          <span class="choice__text">{{ t(keys.removeKeepText) }}</span>
        </phx-radio>
        <phx-radio class="choice data" value="data" [class.on]="withData()">
          <span class="choice__name">{{ t(keys.removeData) }}</span>
          <span class="choice__text">{{ t(keys.removeDataText) }}</span>
        </phx-radio>
      </phx-radio-group>
    }

    <div class="list goes">
      <h3>{{ t(keys.removeGoes) }}</h3>
      <ul>
        @for (line of goes(); track line) {
          <li>
            <phx-icon name="minus" [size]="16" /><span>{{ line }}</span>
          </li>
        }
      </ul>
    </div>
    @if (stays().length > 0) {
      <div class="list stays">
        <h3>{{ t(keys.removeStays) }}</h3>
        <ul>
          @for (line of stays(); track line) {
            <li>
              <phx-icon name="check" [size]="16" /><span>{{ line }}</span>
            </li>
          }
        </ul>
      </div>
    }

    @if (withData()) {
      <div class="confirm">
        <label [attr.for]="confirmId">{{ t(keys.removeConfirm) }}</label>
        <phx-input width="full" autocomplete="off" [id]="confirmId" [formControl]="typed" />
      </div>
    }
    @if (failure(); as text) {
      <phx-banner class="failure" status="danger">{{ text }}</phx-banner>
    }

    <phx-modal-footer>
      <button
        [phxButton]="withData() ? 'danger' : 'primary'"
        type="button"
        class="go"
        [loading]="busy()"
        [disabled]="!ready()"
        (click)="remove()"
      >
        {{ t(withData() ? keys.removeData : keys.removeGoKeep) }}
      </button>
      <button
        phxButton="transparent"
        type="button"
        class="cancel"
        [disabled]="busy()"
        (click)="cancel()"
      >
        {{ t(keys.cancel) }}
      </button>
    </phx-modal-footer>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
    }
    .confirm label {
      display: block;
      margin-bottom: 6px;
      font-weight: 500;
      overflow-wrap: anywhere;
    }
    .choices {
      gap: 8px;
    }
    .choice {
      padding: 12px;
      line-height: 20px;
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-medium);
    }
    .choice.on {
      border-color: var(--phx-accent);
      background-color: var(--phx-selected);
    }
    .choice__name {
      display: block;
      font-weight: 500;
    }
    .choice__text {
      display: block;
      color: var(--phx-ink-muted);
    }
    h3 {
      margin: 0 0 6px;
      font: var(--phx-heading-14);
    }
    ul {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    li {
      display: flex;
      gap: 10px;
      padding: 4px 0;
      overflow-wrap: anywhere;
    }
    li phx-icon {
      flex: none;
      margin-top: 2px;
    }
    .goes li phx-icon {
      color: var(--phx-danger);
    }
    .stays li phx-icon {
      color: var(--phx-success);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppRemoveComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly ref = inject<PhxModalRef<void, RemoveData>>(PhxModalRef);
  private readonly keysOfAttempts: Readonly<Record<RemovalKind, string>> = {
    keep: newIdempotencyKey(),
    data: newIdempotencyKey(),
  };

  readonly data = inject<RemoveData>(PHX_MODAL_DATA);
  protected readonly keys = KEYS;
  protected readonly confirmId = 'hosting-app-remove-confirm';
  protected readonly typed = new FormControl('', { nonNullable: true });
  private readonly written = toSignal(this.typed.valueChanges, { initialValue: '' });
  protected readonly choice = signal<RemovalKind>(this.data.fixed ?? 'keep');
  protected readonly busy = signal(false);
  protected readonly failure = signal<string | null>(null);
  protected readonly withData = computed(() => this.choice() === 'data');
  protected readonly ready = computed(
    () => !this.busy() && (!this.withData() || this.written() === this.data.domain),
  );
  protected readonly goes = computed(() => {
    const shell = this.data.kept ? [] : [this.t(KEYS.removeSite), this.t(KEYS.removeContainers)];
    return this.withData() ? [...shell, this.t(KEYS.removeFiles)] : shell;
  });
  protected readonly stays = computed(() => {
    const files = this.withData() ? [] : [this.t(KEYS.removeFiles)];
    return this.data.dnsRecord ? [...files, this.t(KEYS.removeDns)] : files;
  });

  protected choose(value: unknown): void {
    if (!this.busy() && (value === 'keep' || value === 'data')) {
      this.choice.set(value);
      this.failure.set(null);
    }
  }

  protected async remove(): Promise<void> {
    if (!this.ready()) {
      return;
    }
    const kind = this.choice();
    const withData = kind === 'data';
    this.busy.set(true);
    this.ref.closable.set(false);
    this.failure.set(null);
    const answer = await answerTo<AppRemoval>(
      this.data.client,
      APP_REMOVE,
      withData
        ? { id: this.data.id, data: true, confirm: this.written() }
        : { id: this.data.id, data: false },
      { idempotencyKey: this.keysOfAttempts[kind] },
    );
    this.busy.set(false);
    this.ref.closable.set(true);
    if (!answer.ok) {
      this.failure.set(describeError(this.i18n, answer.error));
      return;
    }
    this.data.removed(answer.data, withData);
    this.ref.close();
  }

  protected cancel(): void {
    if (!this.busy()) {
      this.ref.close();
    }
  }

  protected t(key: string): string {
    return this.i18n.t(key, { app: this.data.app, domain: this.data.domain });
  }
}
