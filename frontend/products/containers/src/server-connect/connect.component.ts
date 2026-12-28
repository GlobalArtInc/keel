import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelClient, KeelDates, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelNavigation, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxToastService,
  PhxWizardComponent,
  type PhxWizardStep,
} from '@globalart/phoenix-ui';
import { answerOf } from '../container-create/create';
import {
  KEYS,
  NAME_MAX,
  NODE_GET,
  POLL_MS,
  SERVER_APPROVE,
  SERVER_CREATE,
  SERVER_INVITE,
  SERVER_LIST,
  SERVER_REJECT,
  answerIn,
  type Invitation,
  type NodeCard,
  type Rejection,
  type Stage,
} from './connect';

type StepId = 'name' | 'command' | 'confirm';

const STEP_OF: Record<Stage['step'], StepId> = {
  name: 'name',
  waiting: 'command',
  expired: 'command',
  answered: 'confirm',
  rejected: 'name',
};

@Component({
  selector: 'keel-containers-server-connect',
  imports: [
    ReactiveFormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxClipboardComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxWizardComponent,
  ],
  template: `
    <phx-form-sheet
      #sheet
      [title]="t(keys.title)"
      [closable]="true"
      [loading]="pending()"
      (closed)="leave()"
      (submitted)="create()"
    >
      <div class="sheet">
        <phx-wizard
          [steps]="steps()"
          [active]="activeStep()"
          [label]="t(keys.title)"
          numbered
          full
        />
        @if (failure(); as text) {
          <phx-banner class="failure" status="danger">{{ text }}</phx-banner>
        }
        @if (step() === 'name') {
          <phx-form-row [label]="t(keys.name)" required data-field="name">
            <div class="cell">
              <phx-input
                [formControl]="name"
                required
                autocomplete="off"
                [maxlength]="nameMax"
                [error]="nameError()"
                width="full"
              />
            </div>
          </phx-form-row>
        }
        @if (invitation(); as invitation) {
          <section class="part run">
            <h2>{{ t(keys.runTitle, { name: asked() }) }}</h2>
            <phx-form-row [label]="t(keys.name)" data-field="name">
              <div class="cell">
                <phx-input [formControl]="name" autocomplete="off" width="full" />
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.command)" data-field="command">
              <div class="cell">
                <div class="shown">
                  <code class="line" tabindex="0">{{ invitation.command }}</code>
                  <phx-clipboard [text]="invitation.command" [label]="t(keys.copyCommand)" />
                </div>
                <p class="help">{{ t(keys.commandHint) }}</p>
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.key)" data-field="key">
              <div class="cell">
                @switch (step()) {
                  @case ('waiting') {
                    <div class="shown">
                      <code class="line" tabindex="0">{{ invitation.key }}</code>
                      <phx-clipboard [text]="invitation.key" [label]="t(keys.copyKey)" />
                    </div>
                    <p class="help">{{ t(keys.keyHint, { time: expiry() }) }}</p>
                  }
                  @case ('answered') {
                    <div class="shown spent">{{ t(keys.keyUsed) }}</div>
                  }
                  @case ('expired') {
                    <div class="shown spent">{{ t(keys.keyExpired, { time: expiry() }) }}</div>
                  }
                }
              </div>
            </phx-form-row>
          </section>
        }
        @if (step() === 'waiting') {
          <section class="part waiting" role="status">
            <h2>{{ t(keys.waitingTitle, { name: asked() }) }}</h2>
            <p class="help">{{ t(keys.waitingText) }}</p>
          </section>
          @if (unread(); as text) {
            <phx-banner class="unread" status="warning">{{ text }}</phx-banner>
          }
        }
        @if (answer(); as answer) {
          <section class="part answered">
            <h2>{{ t(keys.answeredTitle, { name: asked() }) }}</h2>
            <p>{{ t(keys.fingerprintText, { name: asked() }) }}</p>
            <p class="fingerprint">
              <span>{{ answer.shown }}</span>
            </p>
            <p class="help">{{ t(keys.fingerprintHint) }}</p>
            <div class="actions">
              <button
                phxButton="primary"
                type="button"
                class="approve"
                icon="check"
                [disabled]="pending()"
                (click)="approve()"
              >
                {{ t(keys.approve) }}
              </button>
              <button
                phxButton
                type="button"
                class="reject"
                [disabled]="pending()"
                (click)="reject()"
              >
                {{ t(keys.reject) }}
              </button>
            </div>
          </section>
          <section class="part found">
            <h2>{{ t(keys.foundTitle) }}</h2>
            <dl>
              @if (answer.address; as address) {
                <dt>{{ t(keys.address) }}</dt>
                <dd class="address">{{ address }}</dd>
              }
              @if (answer.server; as server) {
                <dt>{{ t(keys.system) }}</dt>
                <dd class="system">{{ server.os }}</dd>
                <dt>{{ t(keys.arch) }}</dt>
                <dd class="arch">{{ server.arch }}</dd>
                <dt>{{ t(keys.version) }}</dt>
                <dd class="version">{{ server.version }}</dd>
              }
            </dl>
            <p class="help">{{ t(keys.foundNote) }}</p>
          </section>
        }
        @if (step() === 'expired') {
          <phx-banner class="expired" status="warning" [title]="t(keys.expiredTitle)">
            {{ t(keys.expiredText) }}
          </phx-banner>
          <div class="actions">
            <button
              phxButton="primary"
              type="button"
              class="reissue"
              icon="refresh-cw"
              [disabled]="pending()"
              (click)="reissue()"
            >
              {{ t(keys.reissue) }}
            </button>
            <button
              phxButton
              type="button"
              class="delete"
              [disabled]="pending()"
              (click)="remove()"
            >
              {{ t(keys.delete) }}
            </button>
          </div>
        }
        @if (rejection(); as rejection) {
          <phx-banner
            class="rejected"
            status="warning"
            [title]="t(keys.rejectedTitle, { name: asked() })"
          >
            {{ t(rejection.removed ? keys.rejectedRemoved : keys.rejectedKept) }}
          </phx-banner>
          @if (rejection.removed) {
            <div class="actions">
              <button
                phxButton="primary"
                type="button"
                class="reissue"
                icon="refresh-cw"
                [disabled]="pending()"
                (click)="reissue()"
              >
                {{ t(keys.reissue) }}
              </button>
            </div>
          }
        }
      </div>
      @if (step() === 'name') {
        <phx-form-footer>
          <button
            phxButton="primary"
            type="button"
            class="create"
            [loading]="pending()"
            [disabled]="!ready()"
            (click)="create()"
          >
            {{ t(keys.submit) }}
          </button>
          <button
            phxButton
            type="button"
            class="cancel"
            [disabled]="pending()"
            (click)="sheet.requestClose()"
          >
            {{ t(keys.cancel) }}
          </button>
        </phx-form-footer>
      }
    </phx-form-sheet>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    phx-form-sheet {
      flex: 1 1 auto;
      min-height: 0;
    }
    .sheet {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      container: containers-server-connect / inline-size;
    }
    .part {
      display: flex;
      flex-direction: column;
      gap: 12px;
      min-width: 0;
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
    }
    .run {
      gap: var(--phx-form-row-gap, 28px);
    }
    h2 {
      margin: 0;
      font: var(--phx-heading-18);
      overflow-wrap: anywhere;
    }
    p {
      margin: 0;
      overflow-wrap: anywhere;
    }
    .cell {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-self: stretch;
      width: 100%;
      min-width: 0;
    }
    .help {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .shown {
      display: flex;
      gap: 8px;
      align-items: center;
      min-width: 0;
      min-height: var(--phx-control-height);
      padding: 0 4px 0 12px;
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-small);
    }
    .line {
      flex: 1 1 auto;
      min-width: 0;
      overflow-x: auto;
      font: var(--phx-mono-14);
      white-space: nowrap;
    }
    .spent {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .fingerprint {
      align-self: flex-start;
      max-width: 100%;
      padding: 12px 16px;
      background-color: var(--phx-ground);
      border-radius: var(--phx-radius-small);
    }
    .fingerprint span {
      display: block;
      max-width: 19.5ch;
      font: var(--phx-mono-14);
      font-size: 20px;
      line-height: 1.6;
    }
    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    dl {
      display: grid;
      grid-template-columns: minmax(0, max-content) minmax(0, 1fr);
      gap: 8px 24px;
      margin: 0;
      font: var(--phx-text-14);
    }
    dt {
      color: var(--phx-ink-muted);
    }
    dd {
      margin: 0;
      overflow-wrap: anywhere;
    }
    @container containers-server-connect (min-width: 880px) {
      .cell {
        display: grid;
        grid-template-columns: minmax(0, 440px) minmax(0, 1fr);
        column-gap: 16px;
        align-items: start;
      }
      .cell .help {
        padding-top: calc((var(--phx-control-height) - 18px) / 2);
      }
    }
  `,
  host: { 'data-view': 'containers.server.create' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersServerConnectComponent {
  readonly keys = KEYS;
  readonly nameMax = NAME_MAX;
  readonly name = new FormControl('', { nonNullable: true });
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly toasts = inject(PhxToastService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly destroyRef = inject(DestroyRef);
  private readonly typed = toSignal(this.name.valueChanges, { initialValue: '' });
  private readonly stage = signal<Stage>({ step: 'name' });
  private readonly heldAsked = signal('');
  private readonly heldPending = signal(false);
  private readonly heldNameError = signal<string | null>(null);
  private readonly heldFailure = signal<string | null>(null);
  private readonly heldUnread = signal<string | null>(null);
  private timer: ReturnType<typeof setTimeout> | null = null;
  private turn = 0;
  private gone = false;
  readonly asked = this.heldAsked.asReadonly();
  readonly pending = this.heldPending.asReadonly();
  readonly nameError = this.heldNameError.asReadonly();
  readonly failure = this.heldFailure.asReadonly();
  readonly unread = this.heldUnread.asReadonly();
  readonly step = computed(() => this.stage().step);
  readonly invitation = computed(() => {
    const stage = this.stage();
    return 'invitation' in stage ? stage.invitation : null;
  });
  readonly answer = computed(() => {
    const stage = this.stage();
    return stage.step === 'answered' ? stage.answer : null;
  });
  readonly rejection = computed(() => {
    const stage = this.stage();
    return stage.step === 'rejected' ? stage : null;
  });
  readonly expiry = computed(() => {
    const invitation = this.invitation();
    return invitation === null
      ? ''
      : this.dates.format(invitation.expiresAt, { timeStyle: 'short' });
  });
  readonly ready = computed(() => this.typed().trim() !== '' && !this.pending());
  readonly activeStep = computed(() => STEP_OF[this.step()]);
  readonly steps = computed<PhxWizardStep[]>(() => {
    const active = this.activeStep();
    const labels: [StepId, string][] = [
      ['name', KEYS.stepName],
      ['command', KEYS.stepCommand],
      ['confirm', KEYS.stepConfirm],
    ];
    return labels.map(([id, key]) => ({ id, label: this.t(key), disabled: id !== active }));
  });

  constructor() {
    this.name.valueChanges
      .pipe(takeUntilDestroyed(this.destroyRef))
      .subscribe(() => this.heldNameError.set(null));
    this.destroyRef.onDestroy(() => {
      this.gone = true;
      this.wipe();
    });
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  async create(): Promise<void> {
    if (this.step() !== 'name' || !this.ready()) {
      return;
    }
    const name = this.name.value.trim();
    this.heldNameError.set(null);
    this.heldFailure.set(null);
    this.heldPending.set(true);
    const envelope = await answerOf<Invitation>(this.client, SERVER_CREATE, { name });
    this.heldPending.set(false);
    if (!envelope.ok) {
      const { code } = envelope.error;
      if (!this.gone && (code === 'conflict' || code === 'validation')) {
        this.heldNameError.set(describeError(this.i18n, envelope.error));
      } else {
        this.refuse(envelope.error);
      }
      return;
    }
    if (this.gone) {
      return;
    }
    this.heldAsked.set(name);
    this.name.setValue(name);
    this.name.disable();
    this.wait(envelope.data);
  }

  async approve(): Promise<void> {
    const stage = this.stage();
    if (stage.step !== 'answered' || this.pending()) {
      return;
    }
    const name = this.asked();
    this.begin();
    const envelope = await answerOf<unknown>(this.client, SERVER_APPROVE, {
      id: stage.invitation.id,
      fingerprint: stage.answer.fingerprint,
    });
    this.heldPending.set(false);
    if (!envelope.ok) {
      this.refuse(envelope.error);
      void this.check();
      return;
    }
    this.connected(name);
  }

  async reject(): Promise<void> {
    const stage = this.stage();
    if (stage.step !== 'answered' || this.pending()) {
      return;
    }
    this.begin();
    const envelope = await answerOf<Rejection>(this.client, SERVER_REJECT, {
      id: stage.invitation.id,
    });
    this.heldPending.set(false);
    if (!envelope.ok) {
      this.refuse(envelope.error);
      void this.check();
      return;
    }
    if (!this.gone) {
      this.stage.set({ step: 'rejected', removed: envelope.data.removed });
    }
  }

  async reissue(): Promise<void> {
    const stage = this.stage();
    if ((stage.step !== 'expired' && stage.step !== 'rejected') || this.pending()) {
      return;
    }
    this.begin();
    const envelope =
      stage.step === 'expired'
        ? await answerOf<Invitation>(this.client, SERVER_INVITE, { id: stage.invitation.id })
        : await answerOf<Invitation>(this.client, SERVER_CREATE, { name: this.asked() });
    this.heldPending.set(false);
    if (!envelope.ok) {
      this.refuse(envelope.error);
      return;
    }
    if (!this.gone) {
      this.wait(envelope.data);
    }
  }

  async remove(): Promise<void> {
    const stage = this.stage();
    if (stage.step !== 'expired' || this.pending()) {
      return;
    }
    this.begin();
    const envelope = await answerOf<Rejection>(this.client, SERVER_REJECT, {
      id: stage.invitation.id,
    });
    this.heldPending.set(false);
    if (!envelope.ok) {
      this.refuse(envelope.error);
      return;
    }
    if (!this.gone) {
      this.leave();
    }
  }

  leave(): void {
    this.wipe();
    this.goToList();
  }

  private begin(): void {
    this.stop();
    this.heldFailure.set(null);
    this.heldPending.set(true);
  }

  private wait(invitation: Invitation): void {
    this.heldUnread.set(null);
    this.stage.set({ step: 'waiting', invitation });
    this.schedule();
  }

  private schedule(): void {
    this.stop();
    this.timer = setTimeout(() => void this.check(), POLL_MS);
  }

  private stop(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.turn++;
  }

  private async check(): Promise<void> {
    const invitation = this.invitation();
    if (this.gone || invitation === null) {
      return;
    }
    const turn = ++this.turn;
    const envelope = await answerOf<NodeCard>(this.client, NODE_GET, { id: invitation.node });
    if (turn !== this.turn) {
      return;
    }
    const waiting = this.step() === 'waiting';
    if (!envelope.ok) {
      this.heldUnread.set(describeError(this.i18n, envelope.error));
      if (waiting && Date.now() >= Date.parse(invitation.expiresAt)) {
        this.expire(invitation);
      } else if (waiting) {
        this.schedule();
      }
      return;
    }
    this.heldUnread.set(null);
    const card = envelope.data;
    if (card.approvedAt !== null) {
      this.connected(this.asked());
      return;
    }
    const answer = card.request === null ? null : answerIn(card);
    if (answer !== null) {
      this.stage.set({ step: 'answered', invitation: { ...invitation, key: '' }, answer });
    } else if (card.request === null || !waiting) {
      this.expire(invitation);
    } else {
      this.schedule();
    }
  }

  private expire(invitation: Invitation): void {
    this.stage.set({ step: 'expired', invitation: { ...invitation, key: '' } });
  }

  private connected(name: string): void {
    this.toasts.success(this.t(KEYS.connected, { name }));
    if (this.gone) {
      return;
    }
    this.leave();
  }

  private refuse(error: CallError): void {
    const text = describeError(this.i18n, error);
    if (this.gone) {
      this.toasts.danger(text, { title: this.t(KEYS.title) });
      return;
    }
    this.heldFailure.set(text);
  }

  private goToList(): void {
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.screen({ screen: SERVER_LIST, params: {} });
      return;
    }
    this.navigation.leave();
  }

  private wipe(): void {
    this.stop();
    this.stage.set({ step: 'name' });
    this.name.enable({ emitEvent: false });
    this.name.setValue('');
    this.heldAsked.set('');
    this.heldFailure.set(null);
    this.heldUnread.set(null);
  }
}
