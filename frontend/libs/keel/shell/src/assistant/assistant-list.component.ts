import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  signal,
  viewChild,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  KeelCallError,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
  type CallOptions,
} from '@globalart/keel/client';
import { newIdempotencyKey, unreachable } from '@globalart/keel/forms';
import type { CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  DAY_FORMAT,
  DONE_KEY,
  KeelListCellDirective,
  KeelListComponent,
  KeelListEmptyDirective,
  KeelNavigation,
  MOMENT_FORMAT,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
  type KeelListCellText,
  type KeelRowItem,
  type Row,
} from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxConfirmService,
  PhxEmptyComponent,
  PhxErrorComponent,
  PhxIconComponent,
  PhxLoaderComponent,
  PhxPanelComponent,
  PhxToastService,
  PhxToggleComponent,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import {
  ASSISTANT_LIST,
  ASSISTANT_STATE,
  ASSISTANT_SWITCH,
  AUDIT_LIST,
  TOKEN_REVOKE,
  auditSearchOf,
  expiryOf,
  inDays,
  netsOf,
  onlyAddresses,
  rightsOf,
  shownNet,
  textOf,
  type AssistantRight,
  type ExpiryState,
} from './assistant';
import { KeelAssistantRightsComponent } from './assistant-rights.component';
import { SETTINGS_SET } from '../settings-value/setting';

export type SwitchState =
  | { phase: 'absent' }
  | { phase: 'loading' }
  | { phase: 'ready'; enabled: boolean }
  | { phase: 'failed'; error: CallError };

export interface ExpiryCell {
  date: string;
  note: string;
  state: ExpiryState;
}

const CREATE_ACTION = 'create';
const REVOKE_ACTION = 'revoke';
const LOG_ACTION = 'log';
const SWITCH_EVENTS = 'settings.*';
const WORD_PREFIX = 'auth.assistant.';
const REVOKE_LINES: readonly string[] = ['now', 'final', 'tasks', 'trail'];
const BLOCKED: readonly string[] = [CREATE_ACTION];
const NOTHING: readonly string[] = [];
const NONE = '—';

@Component({
  selector: 'keel-assistant-list',
  imports: [
    KeelAssistantRightsComponent,
    KeelListCellDirective,
    KeelListComponent,
    KeelListEmptyDirective,
    PhxButtonComponent,
    PhxEmptyComponent,
    PhxErrorComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxPanelComponent,
    PhxToggleComponent,
  ],
  template: `
    @if (descriptor(); as shown) {
      <keel-list
        [descriptor]="shown"
        [params]="context.params"
        [blockedActions]="blocked()"
        [rowItems]="rowItems()"
      >
        <p keelListLead class="lead">{{ word('lead') }}</p>
        @if (power().phase !== 'absent') {
          <phx-panel keelListAbove class="power">
            @switch (power().phase) {
              @case ('loading') {
                <div class="waiting"><phx-loader [size]="24" /></div>
              }
              @case ('failed') {
                <phx-error [text]="failure()" [retryLabel]="retryLabel()" (retry)="ask()" />
              }
              @case ('ready') {
                <div class="switch">
                  <div class="mark mark_toggle">
                    @if (switches) {
                      <phx-toggle
                        [checked]="enabled()"
                        (checkedChange)="flip($event)"
                        [disabled]="switching()"
                        [ariaLabel]="word('power.name')"
                      />
                    }
                  </div>
                  <div class="switch__words">
                    <p class="switch__name">{{ word('power.name') }}</p>
                    <p class="line" data-power>{{ word(enabled() ? 'power.on' : 'power.off') }}</p>
                    @if (!enabled()) {
                      <p class="line line_muted">
                        {{ word(listed() ? 'power.offKept' : 'power.offFirst') }}
                      </p>
                    }
                  </div>
                </div>
              }
            }
            <div class="leaves">
              <div class="mark">
                <phx-icon name="info" />
              </div>
              <p class="line">
                <strong>{{ word('leaves.title') }}.</strong> {{ word('leaves.text') }}
              </p>
            </div>
          </phx-panel>
        }
        <ng-template keelListCell="name" [keelListCellText]="nameText" let-value let-row="row">
          <span class="two" [class.muted]="off()">
            <span class="two__main">{{ value }}</span>
            <span class="two__sub">{{ netsLine(row) }}</span>
          </span>
        </ng-template>
        <ng-template keelListCell="principalLogin" let-row="row">
          <span [class.muted]="off()">{{ userOf(row) }}</span>
        </ng-template>
        <ng-template keelListCell="rights" let-row="row">
          <keel-assistant-rights [rights]="rightsIn(row)" [muted]="off()" />
        </ng-template>
        <ng-template keelListCell="expiresAt" let-row="row">
          @let expiry = expiryIn(row);
          <span class="two" [class.muted]="off()" [attr.data-expiry]="expiry.state">
            <span class="two__main">{{ expiry.date }}</span>
            <span class="two__sub" [class.two__sub_warn]="expiry.state !== 'valid'">{{
              expiry.note
            }}</span>
          </span>
        </ng-template>
        <ng-template keelListCell="lastUsedAt" let-row="row">
          <span [class.muted]="off()">{{ usedOf(row) }}</span>
        </ng-template>
        <ng-template keelListEmpty>
          <phx-empty icon="bot" [title]="word('empty')" [text]="emptyText()" [panel]="false">
            @if (creates() && enabled()) {
              <button phxButton="primary" type="button" icon="plus" (click)="create()">
                {{ word('action.create') }}
              </button>
            }
          </phx-empty>
        </ng-template>
      </keel-list>
    }
    @if (broken(); as error) {
      <phx-panel>
        <phx-error [text]="error" [retryLabel]="retryLabel()" (retry)="load()" />
      </phx-panel>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    .lead {
      flex: 0 0 100%;
      max-width: 80ch;
      margin: 0 0 8px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .waiting {
      display: flex;
      justify-content: center;
      padding: 12px 0;
    }
    .switch,
    .leaves {
      display: flex;
      gap: 12px;
      align-items: flex-start;
    }
    .mark {
      display: flex;
      flex: 0 0 50px;
      justify-content: center;
    }
    .mark_toggle {
      margin-top: -7px;
    }
    keel-assistant-rights {
      padding: 4px 0;
    }
    .switch__words {
      display: flex;
      flex-direction: column;
      gap: 6px;
      min-width: 0;
    }
    .switch__name {
      margin: 0;
      font: var(--phx-heading-18);
      color: var(--phx-ink);
    }
    .line {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      overflow-wrap: anywhere;
    }
    .line_muted {
      color: var(--phx-ink-muted);
    }
    .leaves {
      margin-top: 16px;
      padding-top: 16px;
      border-top: 1px solid var(--phx-line);
    }
    .two {
      display: flex;
      flex-direction: column;
      min-width: 0;
      padding: 4px 0;
    }
    .two__main {
      overflow-wrap: anywhere;
    }
    .two__sub {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .two__sub_warn {
      color: var(--phx-warning);
    }
    .muted {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAssistantListComponent {
  readonly context = injectKeelViewContext();
  protected readonly switches =
    this.context.principal?.level === 'admin' || this.context.principal?.level === 'owner';

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly list = viewChild(KeelListComponent);
  private readonly held = signal<Descriptor | null>(this.context.descriptor ?? null);
  private readonly lost = signal<CallError | null>(null);
  private readonly state = signal<SwitchState>({ phase: 'loading' });
  private readonly audited = signal(false);
  private readonly now = new Date();
  private asked = 0;

  protected readonly switching = signal(false);
  protected readonly descriptor = this.held.asReadonly();
  readonly power = this.state.asReadonly();
  protected readonly broken = computed(() => {
    const error = this.lost();
    return error === null ? null : describeError(this.i18n, error);
  });
  protected readonly creates = computed(() => this.offers(CREATE_ACTION));
  protected readonly enabled = computed(() => {
    const power = this.state();
    return power.phase === 'ready' && power.enabled;
  });
  protected readonly off = computed(() => {
    const power = this.state();
    return power.phase === 'ready' && !power.enabled;
  });
  protected readonly blocked = computed(() =>
    this.creates() && (!this.enabled() || this.switching()) ? BLOCKED : NOTHING,
  );
  protected readonly listed = computed(() => (this.list()?.rowsShown() ?? 0) > 0);
  protected readonly failure = computed(() => {
    const power = this.state();
    return power.phase === 'failed' ? describeError(this.i18n, power.error) : '';
  });
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly emptyText = computed(() => {
    const all = this.word('emptyText');
    if (!this.creates() || this.state().phase !== 'ready') {
      return all;
    }
    return `${this.word(this.enabled() ? 'emptyIssue' : 'emptyOff')} ${all}`;
  });
  protected readonly rowItems = computed<KeelRowItem[]>(() => {
    const items: KeelRowItem[] = [];
    if (this.audited()) {
      items.push({
        id: LOG_ACTION,
        label: this.word('action.log'),
        icon: 'history',
        run: (row) => this.openLog(row),
      });
    }
    if (this.offers(REVOKE_ACTION)) {
      items.push({
        id: REVOKE_ACTION,
        label: this.word('action.revoke'),
        icon: 'trash-2',
        appearance: 'danger',
        run: (row) => void this.revoke(row),
      });
    }
    return items;
  });

  protected readonly nameText: KeelListCellText = (row) => {
    const name = textOf(row, 'name') ?? '';
    const line = this.netsLine(row);
    return name.length > line.length ? name : line;
  };

  constructor() {
    invalidations(inject(KeelEvents).dataInvalidate$, () => [SWITCH_EVENTS])
      .pipe(takeUntilDestroyed())
      .subscribe(() => void this.ask());
    this.load();
  }

  load(): void {
    this.lost.set(null);
    const given = this.held();
    const found = given === null ? this.descriptors.get(ASSISTANT_LIST) : Promise.resolve(given);
    found.then(
      (descriptor) => {
        this.held.set(descriptor);
        void this.ask();
      },
      (error: unknown) => this.lost.set(failureOf(error)),
    );
    this.descriptors.get(AUDIT_LIST).then(
      () => this.audited.set(true),
      () => this.audited.set(false),
    );
  }

  async ask(): Promise<void> {
    const started = ++this.asked;
    if (!this.offers(CREATE_ACTION)) {
      this.state.set({ phase: 'absent' });
      return;
    }
    const envelope = await this.call(ASSISTANT_STATE, {});
    if (started !== this.asked) {
      return;
    }
    if (!envelope.ok) {
      this.state.set({ phase: 'failed', error: envelope.error });
      return;
    }
    const enabled = (envelope.data as Row | null)?.['enabled'];
    if (typeof enabled === 'boolean') {
      this.state.set({ phase: 'ready', enabled });
    } else {
      const error = unreachable(new TypeError(`${ASSISTANT_STATE} answered no state`));
      this.state.set({ phase: 'failed', error });
    }
  }

  async flip(enabled: boolean): Promise<void> {
    if (this.switching() || !this.switches || enabled === this.enabled()) {
      return;
    }
    this.switching.set(true);
    this.asked += 1;
    this.state.set({ phase: 'ready', enabled });
    const envelope = await this.call(
      SETTINGS_SET,
      { key: ASSISTANT_SWITCH, value: enabled },
      { idempotencyKey: newIdempotencyKey() },
    );
    if (!envelope.ok) {
      this.state.set({ phase: 'ready', enabled: !enabled });
      this.toasts.danger(describeError(this.i18n, envelope.error), {
        title: this.word('power.name'),
      });
    }
    this.switching.set(false);
    await this.ask();
  }

  protected word(name: string): string {
    return this.i18n.t(`${WORD_PREFIX}${name}`);
  }

  protected netsLine(row: Row): string {
    const nets = netsOf(row['ipAllow']);
    if (nets.length === 0) {
      return this.word('net.any');
    }
    const kind = onlyAddresses(nets) ? 'net.address' : 'net.network';
    return this.i18n.t(`${WORD_PREFIX}${kind}`, { nets: nets.map(shownNet).join(', ') });
  }

  protected userOf(row: Row): string {
    return textOf(row, 'principalLogin') ?? textOf(row, 'principalId') ?? NONE;
  }

  protected rightsIn(row: Row): AssistantRight[] {
    return rightsOf(row['change'] === true, row['remove'] === true);
  }

  protected expiryIn(row: Row): ExpiryCell {
    const at = textOf(row, 'expiresAt');
    if (at === null) {
      return { date: NONE, note: '', state: 'valid' };
    }
    const { days, state } = expiryOf(at, this.now);
    const note = state === 'expired' ? this.word('expired') : inDays(this.dates.locale(), days);
    return { date: this.dates.format(at, DAY_FORMAT), note, state };
  }

  protected usedOf(row: Row): string {
    const at = textOf(row, 'lastUsedAt');
    return at === null ? this.word('never') : this.dates.format(at, MOMENT_FORMAT);
  }

  protected create(): void {
    const list = this.list();
    const action = this.held()?.ui?.actions?.find((entry) => entry.id === CREATE_ACTION);
    if (list !== undefined && action !== undefined) {
      list.run(action);
    }
  }

  private offers(action: string): boolean {
    return (this.held()?.ui?.actions ?? []).some((entry) => entry.id === action);
  }

  private openLog(row: Row): void {
    const id = textOf(row, 'id');
    if (id !== null) {
      void this.navigation.screen({ screen: AUDIT_LIST, params: { search: auditSearchOf(id) } });
    }
  }

  private async revoke(row: Row): Promise<void> {
    const id = textOf(row, 'id');
    if (id === null) {
      return;
    }
    const label = this.word('action.revoke');
    const facts = [
      `${this.word('principalId')}: ${this.userOf(row)}`,
      `${this.word('column.lastUsedAt')}: ${this.usedOf(row)}`,
    ];
    const answer = await this.confirms.open({
      title: this.i18n.t(`${WORD_PREFIX}revoke.title`, { name: textOf(row, 'name') ?? id }),
      text: facts.join('. '),
      items: REVOKE_LINES.map((line) => this.word(`revoke.${line}`)),
      itemsWrap: true,
      itemsShown: REVOKE_LINES.length,
      confirmLabel: label,
      destructive: true,
    }).afterClosed;
    if (!answer.confirmed) {
      return;
    }
    const envelope = await this.call(TOKEN_REVOKE, { id }, { idempotencyKey: newIdempotencyKey() });
    if (envelope.ok) {
      this.toasts.success(this.i18n.t(DONE_KEY, { action: label }));
    } else {
      this.toasts.danger(describeError(this.i18n, envelope.error), { title: label });
    }
    this.list()?.refresh();
  }

  private call(func: string, params: unknown, options: CallOptions = {}): Promise<Envelope> {
    return firstValueFrom(this.context.client.call(func, params, options)).catch(
      (error: unknown): Envelope => ({ ok: false, error: failureOf(error) }),
    );
  }
}

function failureOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}
