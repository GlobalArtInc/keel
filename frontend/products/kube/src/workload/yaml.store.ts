import { Clipboard } from '@angular/cdk/clipboard';
import { DestroyRef, Injectable, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl } from '@angular/forms';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { injectKeelViewContext } from '@globalart/keel/renderer';
import { PhxConfirmService, PhxToastService } from '@globalart/phoenix-ui';
import { Subject, firstValueFrom } from 'rxjs';
import { KEYS, LOST_ERROR, callErrorOf, type WorkloadDone } from './workload';
import {
  YAML_KEYS,
  YAML_TARGET,
  workloadYaml,
  type WorkloadYaml,
  type WorkloadYamlChecked,
  type YamlProblem,
} from './yaml';

@Injectable()
export class KubeYamlStore {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly clipboard = inject(Clipboard);
  private readonly target =
    inject(YAML_TARGET, { optional: true }) ??
    workloadYaml(String(injectKeelViewContext().params['id'] ?? ''));

  private turn = 0;
  private reads = 0;
  private gone = false;

  readonly editor = new FormControl('', { nonNullable: true });
  readonly opened = signal<WorkloadYaml | null>(null);
  readonly text = signal('');
  readonly reading = signal(false);
  readonly failure = signal<CallError | null>(null);
  readonly checked = signal<WorkloadYamlChecked | null>(null);
  readonly checking = signal(false);
  readonly applying = signal(false);
  readonly problem = signal<YamlProblem | null>(null);
  readonly found = signal<string | null>(null);
  readonly anyway = signal(false);
  readonly sent = new Subject<void>();
  readonly changedError = this.target.errors.changed;

  readonly dirty = computed(() => {
    const opened = this.opened();
    return opened !== null && this.text() !== opened.text;
  });
  readonly unsaved = computed(() => this.dirty() || this.applying());
  readonly checkable = computed(() => this.dirty() && !this.checking() && !this.applying());

  constructor() {
    this.editor.valueChanges.pipe(takeUntilDestroyed()).subscribe((text) => this.edited(text));
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  open(): void {
    if (this.opened() === null) {
      void this.load();
    }
  }

  reread(): void {
    if (this.opened() !== null && !this.dirty() && !this.applying()) {
      void this.load();
    }
  }

  async load(): Promise<void> {
    if (this.reading()) {
      return;
    }
    this.reading.set(true);
    this.failure.set(null);
    const { turn, reads } = this;
    const answer = await this.ask<WorkloadYaml>(this.target.get, this.target.read);
    if (this.gone || reads !== this.reads) {
      return;
    }
    this.reading.set(false);
    if (turn !== this.turn) {
      return;
    }
    if (answer.ok) {
      this.problem.set(null);
      this.opened.set(answer.data);
      this.editor.setValue(answer.data.text);
    } else {
      this.failure.set(answer.error);
    }
  }

  async check(): Promise<void> {
    const opened = this.opened();
    if (opened === null || !this.checkable()) {
      return;
    }
    this.checking.set(true);
    this.checked.set(null);
    this.anyway.set(false);
    this.problem.set(null);
    const turn = this.turn;
    const answer = await this.ask<WorkloadYamlChecked>(this.target.check, {
      ...this.target.write,
      version: opened.version,
      text: this.text(),
    });
    this.checking.set(false);
    if (this.gone || turn !== this.turn) {
      return;
    }
    if (answer.ok) {
      this.checked.set(answer.data);
    } else {
      this.problem.set({ kind: 'failed', error: answer.error });
    }
  }

  applicable(managed: boolean): boolean {
    return (
      this.checked()?.unchanged === false &&
      !this.applying() &&
      (!(managed || this.found() !== null) || this.anyway())
    );
  }

  async apply(known: boolean): Promise<void> {
    const opened = this.opened();
    if (opened === null || !this.applicable(known)) {
      return;
    }
    const managed = known || this.found() !== null;
    this.applying.set(true);
    this.problem.set(null);
    const answer = await firstValueFrom(
      this.client.call<WorkloadDone>(this.target.apply, {
        ...this.target.write,
        version: opened.version,
        text: this.text(),
        managed,
      }),
    ).catch(() => null);
    this.applying.set(false);
    if (this.gone) {
      return;
    }
    if (answer === null || (!answer.ok && answer.error.key === LOST_ERROR)) {
      this.checked.set(null);
      this.problem.set({ kind: 'lost' });
    } else if (answer.ok) {
      this.toasts.success(this.i18n.t(answer.data.seen ? KEYS.done : KEYS.doneUnread));
      this.forget();
      void this.load();
    } else {
      if (answer.error.key === this.target.errors.managed) {
        this.found.set(String(answer.error.params?.['manager'] ?? ''));
        this.anyway.set(false);
      } else {
        this.checked.set(null);
      }
      this.problem.set({ kind: 'failed', error: answer.error });
    }
    this.sent.next();
  }

  cancel(): void {
    this.checked.set(null);
    this.anyway.set(false);
  }

  async discard(): Promise<void> {
    if (!this.dirty() || this.applying() || !(await this.mayLeave())) {
      return;
    }
    const opened = this.opened();
    if (opened !== null) {
      this.problem.set(null);
      this.editor.setValue(opened.text);
    }
  }

  async reopen(): Promise<void> {
    if (!this.applying() && (await this.mayLeave())) {
      await this.load();
    }
  }

  async mayLeave(): Promise<boolean> {
    if (!this.unsaved()) {
      return true;
    }
    const sent = this.applying();
    const agreed = await this.confirms.confirm({
      title: this.i18n.t(sent ? YAML_KEYS.leaveTitle : YAML_KEYS.discardTitle),
      text: this.i18n.t(sent ? YAML_KEYS.leaveText : YAML_KEYS.discardText),
      confirmLabel: this.i18n.t(sent ? YAML_KEYS.leave : YAML_KEYS.discard),
      destructive: !sent,
    });
    return agreed && !this.gone;
  }

  forget(): void {
    this.reads += 1;
    this.reading.set(false);
    this.failure.set(null);
    this.opened.set(null);
    this.problem.set(null);
    this.found.set(null);
    this.editor.setValue('');
  }

  copy(text: string = this.text()): void {
    if (this.clipboard.copy(text)) {
      this.toasts.success(this.i18n.t(YAML_KEYS.copied));
    } else {
      this.toasts.danger(this.i18n.t(YAML_KEYS.copyFailed));
    }
  }

  private edited(text: string): void {
    this.turn += 1;
    this.text.set(text);
    this.cancel();
  }

  private ask<T>(func: string, params: unknown): Promise<Envelope<T>> {
    return firstValueFrom(this.client.call<T>(func, params)).catch(
      (error: unknown): Envelope<T> => ({ ok: false, error: callErrorOf(error) }),
    );
  }
}
