import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  type OnChanges,
  type OnInit,
} from '@angular/core';
import { KeelI18n, KeelRestart, type KeelClient } from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import { DONE_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxPanelComponent,
  PhxProgressBarComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { tellUnanswered } from './change';
import {
  AGAIN_MS,
  ANSWER_MS,
  BUSIES,
  CHANGE_MS,
  FIREWALL_GET,
  FIREWALL_KEEP,
  FIREWALL_REVERT,
  KEEP_COMMAND,
  KEYS,
  NOT_ENTERED,
  NO_TRIAL,
  POLL_MS,
  TRIAL_SECONDS,
  ask,
  canConfirm,
  clock,
  closest,
  firewallOf,
  isError,
  moment,
  pause,
  remaining,
  type Access,
  type Countdown,
  type Firewall,
  type Move,
  type Reading,
} from './firewall';
import { GuardPillComponent } from './pill.component';

export const TICK_MS = 250;

const ASKED_AGAIN = [NOT_ENTERED, ...BUSIES];

export interface MoveLine {
  move: Move;
  before: string;
  after: string;
}

@Component({
  selector: 'keel-guard-trial',
  imports: [
    GuardPillComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxPanelComponent,
    PhxProgressBarComponent,
  ],
  template: `
    <phx-panel>
      <div class="card">
        <h1 class="title">{{ t(keys.trialTitle) }}</h1>
        <div>
          <p class="text text_muted">{{ t(keys.trialLeft) }}</p>
          <p class="timer" role="timer" data-left>{{ clock(left()) }}</p>
        </div>
        <phx-progress-bar
          color="warning"
          [value]="left()"
          [max]="seconds"
          [label]="t(keys.trialLeft)"
        />
        @if (lost()) {
          <phx-banner status="danger" data-state="lost" [title]="t(keys.trialLost)">
            <p class="text">{{ lostText() }}</p>
          </phx-banner>
        } @else {
          <phx-banner
            [status]="entered() ? 'success' : 'info'"
            [attr.data-state]="entered() ? 'entered' : 'waiting'"
          >
            <p class="text">{{ t(entered() ? keys.trialEntered : keys.trialWaiting) }}</p>
            @if (ssh(); as ssh) {
              <p class="text text_muted" data-ssh>{{ ssh }}</p>
            }
          </phx-banner>
          @if (!confirms()) {
            <phx-banner status="warning">{{ t(keys.trialOtherWay) }}</phx-banner>
          }
          <div class="actions">
            <button
              [phxButton]="ready() ? 'primary' : 'default'"
              type="button"
              class="keep"
              [disabled]="!ready()"
              [loading]="keeping()"
              (click)="keep()"
            >
              {{ t(keys.keep) }}
            </button>
            <button
              phxButton
              type="button"
              class="revert"
              [loading]="reverting()"
              (click)="revert()"
            >
              {{ t(keys.revert) }}
            </button>
          </div>
        }
        <p class="text text_muted command">
          {{ t(keys.trialCommand) }} <strong>{{ command }}</strong>
        </p>
      </div>
    </phx-panel>
    @if (moves().length > 0) {
      <phx-panel [title]="t(keys.trialChanges)">
        <ul class="moves">
          @for (line of moves(); track line.move.id) {
            <li class="move" [attr.data-move]="line.move.id">
              <strong class="move__name">{{ line.move.name }}</strong>
              <span class="move__sides">
                <span class="side">
                  <keel-guard-pill
                    [reach]="line.move.before.openTo"
                    [text]="line.move.before.openText"
                  />
                  @if (line.before !== '') {
                    <span class="nets">{{ line.before }}</span>
                  }
                </span>
                <span aria-hidden="true">→</span>
                <span class="side">
                  <keel-guard-pill
                    [reach]="line.move.after.openTo"
                    [text]="line.move.after.openText"
                  />
                  @if (line.after !== '') {
                    <span class="nets">{{ line.after }}</span>
                  }
                </span>
              </span>
            </li>
          }
        </ul>
      </phx-panel>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    .card {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    .title {
      margin: 0;
      font: var(--phx-heading-25);
      color: var(--phx-ink);
      overflow-wrap: anywhere;
    }
    .text {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .text + .text {
      margin-top: 6px;
    }
    .text_muted {
      color: var(--phx-ink-muted);
    }
    .timer {
      margin: 4px 0 0;
      font-size: 56px;
      font-weight: 700;
      line-height: 1;
      font-variant-numeric: tabular-nums;
      color: var(--phx-ink);
    }
    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .moves {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    .move {
      display: flex;
      flex-wrap: wrap;
      gap: 8px 16px;
      align-items: center;
      padding: 10px 0;
      font: var(--phx-text-14);
    }
    .move + .move {
      border-top: 1px solid var(--phx-line);
    }
    .move__name {
      flex: 1 1 200px;
      min-width: 0;
      overflow-wrap: anywhere;
    }
    .move__sides {
      display: flex;
      flex: 2 1 240px;
      flex-wrap: wrap;
      gap: 8px;
      align-items: center;
      min-width: 0;
    }
    .side {
      display: inline-flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 4px;
      min-width: 0;
    }
    .nets {
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    @media (max-width: 640px) {
      .timer {
        font-size: 44px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardTrialComponent implements OnChanges, OnInit {
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);

  readonly client = input.required<KeelClient>();
  readonly reading = input.required<Reading>();
  readonly finished = output<Reading>();

  protected readonly keys = KEYS;
  protected readonly command = KEEP_COMMAND;
  protected readonly seconds = TRIAL_SECONDS;
  protected readonly clock = clock;
  private readonly seen = linkedSignal(() => this.reading().firewall);
  private readonly now = signal(moment());
  private readonly countdown = signal<Countdown | null>(null);
  readonly lost = signal(false);
  private readonly hasAsked = signal(false);
  protected readonly keeping = signal(false);
  protected readonly reverting = signal(false);
  readonly left = computed(() => {
    const countdown = this.countdown();
    return countdown === null ? 0 : remaining(countdown, this.now());
  });
  protected readonly confirms = computed(() => canConfirm(this.seen().entry));
  protected readonly entered = computed(() => this.seen().trial?.isEntered ?? false);
  readonly ready = computed(
    () =>
      this.entered() && this.confirms() && this.left() > 0 && !this.keeping() && !this.reverting(),
  );
  protected readonly ssh = computed(() => {
    const { ssh, trial } = this.seen();
    if (!ssh.isInstalled || trial === null) {
      return null;
    }
    return trial.sshSeen.length === 0
      ? this.t(KEYS.trialSshNone)
      : this.t(KEYS.trialSshSeen, { addresses: trial.sshSeen.join(', ') });
  });
  protected readonly lostText = computed(() => {
    if (this.left() === 0) {
      return this.t(KEYS.trialEnded);
    }
    const key = this.hasAsked() ? KEYS.trialLostKept : KEYS.trialLostText;
    return this.t(key, { left: clock(this.left()) });
  });
  protected readonly moves = computed<MoveLine[]>(() =>
    (this.seen().trial?.changes ?? []).map((move) => {
      const sameWords = move.before.openText === move.after.openText;
      return {
        move,
        before: sameWords ? nets(move.before) : '',
        after: sameWords ? nets(move.after) : '',
      };
    }),
  );
  private readonly interrupted = new Subject<void>();
  private round = 0;
  private turn = 0;
  private waiting: ReturnType<typeof setTimeout> | undefined;
  private gone = false;

  constructor() {
    const release = inject(KeelRestart).hold();
    const ticking = setInterval(() => this.now.set(moment()), TICK_MS);
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      clearTimeout(this.waiting);
      clearInterval(ticking);
      release();
    });
  }

  ngOnChanges(): void {
    this.follow(this.reading());
  }

  ngOnInit(): void {
    void this.poll(this.round);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  async keep(): Promise<void> {
    const trial = this.seen().trial;
    if (trial === null || !this.ready()) {
      return;
    }
    const turn = ++this.turn;
    this.keeping.set(true);
    this.hasAsked.set(true);
    let key = newIdempotencyKey();
    while (!this.gone && turn === this.turn && this.isRunning()) {
      const { envelope, isAnswered } = await ask(
        this.client(),
        FIREWALL_KEEP,
        { id: trial.id },
        { idempotencyKey: key },
        ANSWER_MS,
        this.interrupted,
      );
      if (turn !== this.turn) {
        return;
      }
      if (envelope.ok) {
        this.toasts.success(this.t(DONE_KEY, { action: this.t(KEYS.keep) }));
        break;
      }
      if (isAnswered && !ASKED_AGAIN.includes(envelope.error.key)) {
        this.hasAsked.set(envelope.error.key === NO_TRIAL);
        this.complain(envelope.error, KEYS.keep);
        break;
      }
      if (isAnswered) {
        key = newIdempotencyKey();
      }
      await pause(AGAIN_MS);
    }
    if (turn === this.turn) {
      this.keeping.set(false);
      await this.refresh();
    }
  }

  async revert(): Promise<void> {
    const trial = this.seen().trial;
    if (trial === null || this.reverting()) {
      return;
    }
    this.turn += 1;
    this.interrupted.next();
    this.keeping.set(false);
    this.reverting.set(true);
    const { envelope, isAnswered } = await ask(
      this.client(),
      FIREWALL_REVERT,
      { id: trial.id },
      { idempotencyKey: newIdempotencyKey() },
      CHANGE_MS,
    );
    if (envelope.ok) {
      this.hasAsked.set(false);
    }
    const after = await this.refresh();
    this.reverting.set(false);
    if (envelope.ok) {
      return;
    }
    if (!isAnswered) {
      tellUnanswered(this.toasts, this.i18n, KEYS.revert);
    } else if (envelope.error.key === NO_TRIAL && (after?.trial ?? null) === null) {
      const title = this.t(KEYS.revert);
      this.toasts.warning(this.t(KEYS.trialKept), { title, timeout: 0, closable: true });
    } else {
      this.complain(envelope.error, KEYS.revert);
    }
  }

  private complain(error: CallError, action: string): void {
    this.toasts.danger(describeError(this.i18n, error), { title: this.t(action) });
  }

  private isRunning(): boolean {
    const countdown = this.countdown();
    return countdown !== null && remaining(countdown, moment()) > 0;
  }

  private follow({ firewall, sent }: Reading): void {
    const trial = firewall.trial;
    if (trial === null) {
      return;
    }
    const now = moment();
    const held = this.countdown();
    if (held !== null && held.id !== trial.id) {
      this.hasAsked.set(false);
    }
    this.countdown.set(closest(held, { id: trial.id, left: trial.left, sent }, now));
    this.seen.set(firewall);
    this.now.set(now);
  }

  private schedule(round: number): void {
    if (!this.gone && round === this.round) {
      this.waiting = setTimeout(() => void this.poll(round), POLL_MS);
    }
  }

  private refresh(): Promise<Firewall | null> {
    clearTimeout(this.waiting);
    return this.poll(++this.round);
  }

  private async poll(round: number): Promise<Firewall | null> {
    if (this.gone) {
      return null;
    }
    const { envelope, isAnswered, sent } = await ask(this.client(), FIREWALL_GET, {});
    if (this.gone || round !== this.round) {
      return null;
    }
    this.lost.set(!isAnswered);
    const read = firewallOf(envelope);
    if (isError(read)) {
      this.schedule(round);
      return null;
    }
    if (read.trial === null) {
      this.gone = true;
      this.finished.emit({ firewall: read, sent });
      return read;
    }
    this.follow({ firewall: read, sent });
    this.schedule(round);
    return read;
  }
}

function nets(access: Access): string {
  return [...access.addresses, ...access.alwaysFrom].join(', ');
}
