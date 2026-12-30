import { Directive, inject, signal } from '@angular/core';
import { KeelI18n, type KeelClient } from '@globalart/keel/client';
import { describeError } from '@globalart/keel/renderer';
import { PHX_MODAL_DATA, PhxModalRef, PhxModalService } from '@globalart/phoenix-ui';
import { change } from './change';
import { CANCEL_KEY, KEYS, type Answered, type Entry } from './firewall';

export interface ChangeData {
  client: KeelClient;
  entry: Entry;
  settled: (answered: Answered) => void;
}

@Directive()
export abstract class GuardChangeDialog<D extends ChangeData> {
  private readonly i18n = inject(KeelI18n);
  private readonly modals = inject(PhxModalService);
  private readonly ref = inject<PhxModalRef<boolean, D>>(PhxModalRef);

  readonly data = inject<D>(PHX_MODAL_DATA);
  protected readonly keys = KEYS;
  protected readonly busy = signal(false);
  protected readonly failure = signal<string | null>(null);
  protected readonly cancelLabel = this.t(CANCEL_KEY);

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  cancel(): void {
    if (!this.busy()) {
      this.ref.close();
    }
  }

  protected async send(func: string, params: object): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.occupy(true);
    this.failure.set(null);
    const { client, entry, settled } = this.data;
    const isWanted = () => this.ref.isOpen;
    const answered = await change(
      { client, modals: this.modals, i18n: this.i18n },
      { func, params, entry, isWanted },
    ).finally(() => this.occupy(false));
    if (answered === null) {
      return;
    }
    if (!answered.envelope.ok && answered.isAnswered && isWanted()) {
      this.failure.set(describeError(this.i18n, answered.envelope.error));
      return;
    }
    settled(answered);
    this.ref.close(true);
  }

  private occupy(isBusy: boolean): void {
    this.busy.set(isBusy);
    this.ref.closable.set(!isBusy);
  }
}
