import { DOCUMENT } from '@angular/common';
import { ChangeDetectionStrategy, Component, DestroyRef, inject, signal } from '@angular/core';
import { KeelI18n, type KeelClient } from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import { describeError } from '@globalart/keel/renderer';
import {
  PHX_MODAL_DATA,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxLoaderComponent,
  PhxModalFooterComponent,
  PhxModalRef,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { APP_PASSWORD, KEYS, PASSWORD_GONE, type AppPassword } from './apps';
import { COPIED_KEY, COPY_FAILED_KEY, MASKED_VALUE, UNAVAILABLE_CODE, answerTo } from './show';

export interface PasswordData {
  client: KeelClient;
  id: string;
  signIn: string | null;
  claimed: () => void;
}

@Component({
  selector: 'panel-app-password',
  imports: [
    PhxBannerComponent,
    PhxButtonComponent,
    PhxClipboardComponent,
    PhxLoaderComponent,
    PhxModalFooterComponent,
  ],
  template: `
    @if (secret(); as secret) {
      <phx-banner status="warning">{{ t(keys.passwordOnce) }}</phx-banner>
      <div class="field">
        <span class="cap">{{ t(keys.passwordLogin) }}</span>
        <div class="box">
          <span class="text login">{{ secret.login }}</span>
          <phx-clipboard [text]="secret.login" (failed)="copyFailed()" />
        </div>
      </div>
      <div class="field">
        <span class="cap">{{ t(keys.passwordPassword) }}</span>
        <div class="box">
          <span class="text secret">{{ secret.password }}</span>
          <phx-clipboard [text]="secret.password" (failed)="copyFailed()" />
        </div>
      </div>
      <phx-modal-footer>
        @if (data.signIn) {
          <button phxButton="primary" type="button" class="copy-enter" (click)="enter()">
            {{ t(keys.passwordCopyEnter) }}
          </button>
        } @else {
          <button phxButton="primary" type="button" class="copy" (click)="copy()">
            {{ t(keys.passwordCopy) }}
          </button>
        }
        <button phxButton="transparent" type="button" class="saved" (click)="close()">
          {{ t(keys.passwordSaved) }}
        </button>
      </phx-modal-footer>
    } @else if (failure(); as text) {
      <phx-banner class="failure" status="danger">{{ text }}</phx-banner>
      @if (retryable()) {
        <phx-modal-footer>
          <button phxButton="primary" type="button" class="again" (click)="claim()">
            {{ t(keys.retry) }}
          </button>
        </phx-modal-footer>
      }
    } @else {
      <div class="loading"><phx-loader [size]="24" /></div>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
    }
    .cap {
      display: block;
      margin-bottom: 6px;
      font-weight: 500;
    }
    .box {
      display: flex;
      gap: 12px;
      align-items: center;
      min-height: 48px;
      padding: 0 8px 0 16px;
      background-color: var(--phx-selected);
      border-radius: var(--phx-radius-medium);
    }
    .text {
      flex: 1;
      min-width: 0;
      overflow-wrap: anywhere;
    }
    .secret {
      font: var(--phx-mono-14);
      font-size: 16px;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppPasswordComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly view = inject(DOCUMENT).defaultView;
  private readonly ref = inject<PhxModalRef<void, PasswordData>>(PhxModalRef);
  private readonly key = newIdempotencyKey();
  private asking = false;
  private gone = false;

  readonly data = inject<PasswordData>(PHX_MODAL_DATA);
  protected readonly keys = KEYS;
  protected readonly secret = signal<AppPassword | null>(null);
  protected readonly failure = signal<string | null>(null);
  protected readonly retryable = signal(false);

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.secret.set(null);
    });
    void this.claim();
  }

  protected async claim(): Promise<void> {
    if (this.asking) {
      return;
    }
    this.asking = true;
    this.ref.closable.set(false);
    this.failure.set(null);
    const answer = await answerTo<AppPassword>(
      this.data.client,
      APP_PASSWORD,
      { id: this.data.id },
      { idempotencyKey: this.key },
    );
    this.asking = false;
    this.ref.closable.set(true);
    if (this.gone) {
      return;
    }
    if (!answer.ok) {
      this.retryable.set(answer.error.code === UNAVAILABLE_CODE);
      this.failure.set(describeError(this.i18n, answer.error));
      if (!this.retryable()) {
        this.data.claimed();
      }
      return;
    }
    if (answer.data.password === MASKED_VALUE) {
      this.retryable.set(false);
      this.failure.set(this.t(PASSWORD_GONE));
    } else {
      this.secret.set(answer.data);
    }
    this.data.claimed();
  }

  protected async enter(): Promise<void> {
    const secret = this.secret();
    const address = this.data.signIn;
    if (secret === null || address === null || !(await this.write(secret.password))) {
      return;
    }
    const tab = this.view?.open(address, '_blank');
    if (!tab) {
      this.toasts.success(this.t(COPIED_KEY));
      return;
    }
    tab.opener = null;
    this.close();
  }

  protected async copy(): Promise<void> {
    const secret = this.secret();
    if (secret !== null && (await this.write(secret.password))) {
      this.toasts.success(this.t(COPIED_KEY));
    }
  }

  protected copyFailed(): void {
    this.toasts.danger(this.t(COPY_FAILED_KEY));
  }

  protected close(): void {
    this.secret.set(null);
    this.ref.close();
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private async write(text: string): Promise<boolean> {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      this.copyFailed();
      return false;
    }
  }
}
