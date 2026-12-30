import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
  viewChild,
} from '@angular/core';
import { KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import { newIdempotencyKey, unreachable } from '@globalart/keel/forms';
import type { CallError, Descriptor } from '@globalart/keel/meta';
import {
  KeelListCellDirective,
  KeelListComponent,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  type KeelRowItem,
  type Row,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxConfirmService,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxModalService,
  PhxPanelComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { change, tellUnanswered, type Changer } from './change';
import type { ChangeData } from './dialog';
import { GuardEditComponent, type EditData } from './edit.component';
import { GuardEnableComponent, type EnableData } from './enable.component';
import {
  AGAIN_MS,
  BUSIES,
  CHANGE_MS,
  FIREWALL_GET,
  FIREWALL_OFF,
  FIREWALL_OFF_PREVIEW,
  FIREWALL_ON,
  FIREWALL_REVERT,
  KEYS,
  PORT_CLOSE,
  PORT_LIST,
  ROWS_MAX,
  ask,
  firewallOf,
  isError,
  pause,
  portsOf,
  startedBy,
  type Answered,
  type Countdown,
  type Firewall,
  type Foreign,
  type Port,
  type Preview,
  type Reading,
  type RolledBack,
  type Said,
} from './firewall';
import { GuardOpenComponent } from './open.component';
import { GuardPillComponent } from './pill.component';
import { GuardTrialComponent } from './trial.component';

const DIALOG_WIDTH = 560;
const WIDE_DIALOG_WIDTH = 720;
const CONFLICT_PROBLEM = 'guard.problem.conflict';
const FIREWALLS = ['ufw', 'firewalld', 'old_tables', 'cluster'];

export interface ForeignNote {
  title: string;
  text: string;
  hint: string;
  also: string;
}

@Component({
  selector: 'keel-guard-firewall',
  imports: [
    GuardPillComponent,
    GuardTrialComponent,
    KeelListCellDirective,
    KeelListComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (held(); as reading) {
      @let shown = reading.firewall;
      @if (shown.trial !== null) {
        <keel-guard-trial
          [client]="context.client"
          [reading]="reading"
          (finished)="apply($event)"
        />
      } @else if (ports(); as descriptor) {
        <keel-list [descriptor]="descriptor" [rowItems]="rowItems()">
          <p keelListLead class="lead" data-subtitle>{{ subtitle() }}</p>
          <div keelListLead class="buttons">
            @if (shown.isOn) {
              @if (shown.isManageable) {
                <button
                  phxButton="primary"
                  type="button"
                  icon="plus"
                  class="open"
                  (click)="openPort()"
                >
                  {{ t(keys.openPort) }}
                </button>
              }
              <button
                phxButton
                type="button"
                class="off"
                [loading]="isRunning(keys.turnOff)"
                (click)="turnOff()"
              >
                {{ t(keys.turnOff) }}
              </button>
            }
            @if (shown.conflicts.length > 0 && !(shown.isOn && shown.isManageable)) {
              <button phxButton="primary" type="button" class="recheck" (click)="load()">
                {{ t(keys.recheck) }}
              </button>
            } @else if (shown.isManageable && !shown.isOn) {
              <button
                phxButton="primary"
                type="button"
                class="on"
                [loading]="isRunning(keys.turnOn)"
                (click)="turnOn()"
              >
                {{ t(keys.turnOn) }}
              </button>
            }
          </div>
          @if (noted()) {
            <div keelListAbove class="above">
              @if (obstacle(); as obstacle) {
                <phx-banner status="warning" data-obstacle>{{ obstacle }}</phx-banner>
              }
              @if (shown.rolledBack; as back) {
                <phx-banner status="warning" data-rolled-back [title]="backTitle(back)">
                  <p class="line">{{ t(keys.rolledBackText) }}</p>
                  <div class="buttons">
                    @if (back.canRepeat && shown.isManageable && shown.conflicts.length === 0) {
                      <button
                        phxButton="primary"
                        type="button"
                        class="repeat"
                        [loading]="isRunning(keys.repeat)"
                        (click)="repeat(back)"
                      >
                        {{ t(keys.repeat) }}
                      </button>
                    }
                    @if (shown.isManageable) {
                      <button phxButton type="button" class="dismiss" (click)="dismiss(back)">
                        {{ t(keys.dismiss) }}
                      </button>
                    }
                  </div>
                </phx-banner>
              }
              @if (foreign(); as foreign) {
                <phx-banner status="warning" data-foreign [title]="foreign.title">
                  <p class="line">{{ foreign.text }}</p>
                  <p class="line line_muted">{{ foreign.hint }}</p>
                  @if (foreign.also !== '') {
                    <details class="also" data-also>
                      <summary class="also__summary">{{ t(keys.foreignDetails) }}</summary>
                      <p class="line line_muted line_also">{{ foreign.also }}</p>
                    </details>
                  }
                </phx-banner>
              }
              @for (problem of problems(); track $index) {
                <phx-banner status="warning" data-problem>{{ problem }}</phx-banner>
              }
              @if (shown.isFtpSilent) {
                <phx-banner status="warning" data-ftp>{{ t(keys.ftpSilent) }}</phx-banner>
              }
            </div>
          }
          <ng-template keelListCell="openTo" let-row="row">
            @let port = portOf(row);
            <span class="reach">
              <keel-guard-pill [reach]="port.openTo" [text]="port.openText" />
              @if (port.overlaps.length > 0) {
                <span class="reach__more">{{ overlapsOf(port) }}</span>
              }
            </span>
          </ng-template>
        </keel-list>
        @if (footnotes()) {
          <phx-banner status="info" data-footnotes>
            <p class="line">{{ t(keys.guests) }}</p>
            <p class="line">{{ t(keys.containers) }}</p>
            <p class="line">{{ t(keys.outside) }}</p>
          </phx-banner>
        }
      }
    }
    @if (broken(); as error) {
      <phx-panel>
        <phx-error [text]="error" [retryLabel]="t(retry)" (retry)="load()" />
      </phx-panel>
    } @else if (firewall() === null) {
      <phx-panel
        ><div class="waiting"><phx-loader [size]="24" /></div
      ></phx-panel>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-height: 0;
    }
    .lead {
      flex: 0 0 100%;
      margin: 0 0 8px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .above {
      display: flex;
      flex-direction: column;
      gap: 12px;
    }
    .above .buttons {
      margin-top: 12px;
    }
    .line {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .line + .line {
      margin-top: 6px;
    }
    .line_muted {
      color: var(--phx-ink-muted);
    }
    .line_also::first-letter {
      text-transform: uppercase;
    }
    .also {
      margin-top: 6px;
    }
    .also__summary {
      width: fit-content;
      font: var(--phx-text-14);
      color: var(--phx-accent-text);
      cursor: pointer;
    }
    .also__summary + .line {
      margin-top: 6px;
    }
    .reach {
      display: inline-flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 4px;
      min-width: 0;
    }
    .reach__more {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .waiting {
      display: flex;
      justify-content: center;
      padding: 12px 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardFirewallComponent {
  readonly context = injectKeelViewContext();

  private readonly i18n = inject(KeelI18n);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly modals = inject(PhxModalService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly list = viewChild(KeelListComponent);
  protected readonly held = signal<Reading | null>(null);
  private readonly described = signal<Descriptor | null>(null);
  private readonly lost = signal<CallError | null>(null);
  private readonly running = signal<readonly string[]>([]);
  private asked = 0;
  private gone = false;

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  readonly firewall = computed(() => this.held()?.firewall ?? null);
  protected readonly ports = this.described.asReadonly();
  protected readonly broken = computed(() => {
    const error = this.lost();
    return error === null ? null : describeError(this.i18n, error);
  });
  protected readonly subtitle = computed(() => {
    const shown = this.firewall();
    if (shown === null) {
      return '';
    }
    if (shown.conflicts.length > 0 && !shown.isOn) {
      return this.t(KEYS.blocked);
    }
    if (!shown.isManageable) {
      return this.t(KEYS.unmanaged);
    }
    if (shown.state === 'not_loaded') {
      return this.t(KEYS.notLoaded);
    }
    return shown.isOn ? this.t(KEYS.on, { count: shown.rules ?? 0 }) : this.t(KEYS.off);
  });
  protected readonly obstacle = computed(() => {
    const said = this.firewall()?.obstacle ?? null;
    return said === null ? null : this.said(said);
  });
  protected readonly foreign = computed<ForeignNote | null>(() => {
    const conflicts = this.firewall()?.conflicts ?? [];
    if (conflicts.length === 0) {
      return null;
    }
    const found = [...new Set(conflicts.map((one) => one.found))];
    const firewalls = found.filter((one) => FIREWALLS.includes(one));
    const named = firewalls.length > 0 ? firewalls : found;
    const names = this.foundText(conflicts, named);
    return {
      title: this.t(KEYS.foreignTitle, { names }),
      text: this.t(KEYS.foreignText),
      hint: this.t(KEYS.foreignHint, { names }),
      also: this.foundText(
        conflicts,
        found.filter((one) => !named.includes(one)),
      ),
    };
  });
  protected readonly problems = computed(() => {
    const shown = this.firewall();
    const all = shown?.problems ?? [];
    const conflicting = (shown?.conflicts.length ?? 0) > 0;
    return all
      .filter((one) => !(conflicting && one.key === CONFLICT_PROBLEM))
      .map((one) => this.said(one));
  });
  protected readonly noted = computed(() => {
    const shown = this.firewall();
    return (
      shown !== null &&
      (shown.obstacle !== null ||
        shown.rolledBack !== null ||
        shown.conflicts.length > 0 ||
        shown.isFtpSilent ||
        this.problems().length > 0)
    );
  });
  protected readonly footnotes = computed(() => {
    const shown = this.firewall();
    return shown !== null && shown.conflicts.length === 0 && shown.rolledBack === null;
  });
  protected readonly rowItems = computed<KeelRowItem[]>(() => {
    if (this.firewall()?.isManageable !== true) {
      return [];
    }
    return [
      {
        id: 'edit',
        label: this.t(KEYS.edit),
        icon: 'pencil',
        hidden: (row) => !this.portOf(row).canEdit,
        run: (row) => void this.edit(this.portOf(row)),
      },
      {
        id: 'close',
        label: this.t(KEYS.close),
        icon: 'lock',
        appearance: 'danger',
        hidden: (row) => !this.portOf(row).canClose,
        run: (row) => void this.close(this.portOf(row)),
      },
    ];
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => (this.gone = true));
    void this.load();
  }

  async load(isTold = false): Promise<void> {
    const started = ++this.asked;
    this.lost.set(null);
    if (this.described() === null) {
      try {
        this.described.set(await this.descriptors.get(PORT_LIST));
      } catch (error: unknown) {
        this.lost.set(unreachable(error));
        return;
      }
    }
    while (!this.gone && started === this.asked) {
      const { envelope, isAnswered, sent } = await ask(this.context.client, FIREWALL_GET, {});
      if (this.gone || started !== this.asked) {
        return;
      }
      const read = firewallOf(envelope);
      if (!isError(read)) {
        this.apply({ firewall: read, sent });
        return;
      }
      if (this.held() === null) {
        this.lost.set(read);
        return;
      }
      const isFinal = isAnswered && !BUSIES.includes(read.key);
      if (isFinal || !isTold) {
        this.complain(read, KEYS.title);
        isTold = true;
      }
      if (isFinal) {
        return;
      }
      await pause(AGAIN_MS);
    }
  }

  apply(reading: Reading): void {
    this.asked += 1;
    this.held.set(reading);
    this.list()?.refresh();
  }

  protected isRunning(action: string): boolean {
    return this.running().includes(action);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected portOf(row: Row): Port {
    return row as unknown as Port;
  }

  protected overlapsOf(port: Port): string {
    return this.t(KEYS.overlaps, { names: port.overlaps.join(', ') });
  }

  protected backTitle(back: RolledBack): string {
    return this.t(`${KEYS.rolledBack}.${back.why}`);
  }

  protected async turnOn(): Promise<void> {
    const shown = this.firewall();
    const params = { page: 1, pageSize: ROWS_MAX };
    const listed = await this.act(KEYS.turnOn, () => ask(this.context.client, PORT_LIST, params));
    if (shown === null || listed === null || this.gone) {
      return;
    }
    const ports = portsOf(listed.envelope);
    if (isError(ports)) {
      this.complain(ports, KEYS.turnOn);
      return;
    }
    const ref = this.modals.open<GuardEnableComponent, EnableData, boolean>(GuardEnableComponent, {
      title: this.t(KEYS.enableTitle),
      width: WIDE_DIALOG_WIDTH,
      data: { ...this.dialog(shown, KEYS.turnOn), ports: ports.filter((port) => port.isOffered) },
    });
    await this.after(firstValueFrom(ref.afterClosed, { defaultValue: undefined }));
  }

  protected async openPort(): Promise<void> {
    const shown = this.firewall();
    if (shown === null) {
      return;
    }
    const ref = this.modals.open<GuardOpenComponent, ChangeData, boolean>(GuardOpenComponent, {
      title: this.t(KEYS.openTitle),
      width: DIALOG_WIDTH,
      data: this.dialog(shown, KEYS.openPort),
    });
    await this.after(firstValueFrom(ref.afterClosed, { defaultValue: undefined }));
  }

  protected async turnOff(): Promise<void> {
    const asked = await this.act(KEYS.turnOff, () =>
      ask(this.context.client, FIREWALL_OFF_PREVIEW, {}),
    );
    if (asked === null || this.gone) {
      return;
    }
    if (!asked.envelope.ok) {
      this.complain(asked.envelope.error, KEYS.turnOff);
      return;
    }
    const preview = (asked.envelope.data ?? {}) as Preview;
    const answer = await this.confirms.open({
      title: this.t(KEYS.offTitle),
      text: this.t(KEYS.offText),
      banner: preview.banner ?? undefined,
      bannerStatus: 'warning',
      items: preview.items ?? [],
      itemsWrap: true,
      confirmLabel: this.t(KEYS.turnOff),
      destructive: true,
    }).afterClosed;
    if (answer.confirmed) {
      await this.run(KEYS.turnOff, () => this.tell(FIREWALL_OFF, {}));
    }
  }

  protected async repeat(back: RolledBack): Promise<void> {
    const shown = this.firewall();
    if (shown !== null) {
      await this.run(KEYS.repeat, () => this.change(shown, FIREWALL_ON, { again: back.id }));
    }
  }

  protected async dismiss(back: RolledBack): Promise<void> {
    await this.run(KEYS.dismiss, () => this.tell(FIREWALL_REVERT, { id: back.id }));
  }

  private async edit(port: Port): Promise<void> {
    const shown = this.firewall();
    if (shown === null) {
      return;
    }
    const ref = this.modals.open<GuardEditComponent, EditData, boolean>(GuardEditComponent, {
      title: this.t(KEYS.editTitle, { name: port.name }),
      width: DIALOG_WIDTH,
      data: { ...this.dialog(shown, KEYS.edit), port },
    });
    await this.after(firstValueFrom(ref.afterClosed, { defaultValue: undefined }));
  }

  private async close(port: Port): Promise<void> {
    const shown = this.firewall();
    if (shown === null) {
      return;
    }
    const closed = async () => {
      const answer = await this.confirms.open({
        title: this.t(KEYS.closeTitle, { name: port.name }),
        text: this.t(KEYS.closeText),
        confirmLabel: this.t(KEYS.close),
        destructive: true,
      }).afterClosed;
      const params = { id: port.id, revision: port.revision };
      return answer.confirmed ? this.change(shown, PORT_CLOSE, params) : null;
    };
    await this.run(KEYS.close, closed, `${KEYS.close} ${port.id}`);
  }

  private async act<T>(action: string, work: () => Promise<T>): Promise<T | null> {
    if (this.isRunning(action)) {
      return null;
    }
    this.running.update((running) => [...running, action]);
    try {
      return await work();
    } finally {
      this.running.update((running) => running.filter((one) => one !== action));
    }
  }

  private async run(
    action: string,
    work: () => Promise<Answered | null>,
    lock = action,
  ): Promise<void> {
    const answered = await this.act(lock, work);
    if (answered !== null) {
      this.settle(answered, action);
    }
  }

  private tell(func: string, params: object): Promise<Answered> {
    const options = { idempotencyKey: newIdempotencyKey() };
    return ask(this.context.client, func, params, options, CHANGE_MS);
  }

  private change(shown: Firewall, func: string, params: object): Promise<Answered | null> {
    const isWanted = () => !this.gone;
    return change(this.changer(), { func, params, entry: shown.entry, isWanted });
  }

  private dialog(shown: Firewall, action: string): ChangeData {
    return {
      client: this.context.client,
      entry: shown.entry,
      settled: (answered) => this.settle(answered, action),
    };
  }

  private async after(closed: Promise<boolean | undefined>): Promise<void> {
    if ((await closed) !== true) {
      await this.load();
    }
  }

  private settle(answered: Answered, action: string): void {
    if (!answered.isAnswered) {
      tellUnanswered(this.toasts, this.i18n, action);
    } else if (!answered.envelope.ok) {
      this.complain(answered.envelope.error, action);
    }
    const started = startedBy(answered);
    const shown = this.firewall();
    if (started !== null && shown !== null) {
      this.apply(begun(shown, started));
    } else {
      void this.load(!answered.isAnswered);
    }
  }

  private changer(): Changer {
    return { client: this.context.client, modals: this.modals, i18n: this.i18n };
  }

  private foundText(conflicts: Foreign[], found: string[]): string {
    return found
      .map((one) => {
        const places = conflicts.filter((conflict) => conflict.found === one);
        const place = places.map((conflict) => conflict.place ?? '').join(', ');
        return this.t(`${KEYS.foreignFound}.${one}`, { place });
      })
      .join(', ');
  }

  private said(said: Said): string {
    return this.t(said.key, said.params);
  }

  private complain(error: CallError, action: string): void {
    this.toasts.danger(describeError(this.i18n, error), { title: this.t(action) });
  }
}

function begun(shown: Firewall, { id, left, sent }: Countdown): Reading {
  const trial = { id, left, isEntered: false, sshSeen: [], changes: [] };
  return { firewall: { ...shown, state: 'trial', rolledBack: null, trial }, sent };
}
