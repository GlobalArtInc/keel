import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelClient, KeelDates, KeelEvents, KeelI18n } from '@globalart/keel/client';
import type { CallError, ConfirmPreview } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelTasks,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxConfirmService,
  PhxErrorComponent,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxSelectComponent,
  PhxSwitcherComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  PhxToastService,
  type PhxSelectOption,
  type PhxSwitcherOption,
} from '@globalart/phoenix-ui';
import { PhxDiffComponent } from '@globalart/phoenix-ui/diff';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { answerOf } from '../container-create/create';
import { StackAddressesComponent } from './addresses.component';
import { StackChangesComponent } from './changes.component';
import { StackForm } from './form';
import { goToLine } from './goto';
import { StackInputsComponent } from './inputs.component';
import { StackMembersComponent } from './members.component';
import {
  CHECK_DELAY_MS,
  KEYS,
  NOTHING_TO_DO,
  PLAN_CHANGED,
  SERVERS_PAGE,
  SERVER_OPTIONS,
  STACK_APPLY,
  STACK_CHECK,
  STACK_DELETE,
  STACK_GET,
  STACK_LIST,
  STACK_MASKS,
  STACK_PLAN,
  STACK_REMOVE,
  STACK_REMOVE_PREVIEW,
  STACK_RESTART,
  STACK_SAVE,
  STACK_START,
  STACK_STOP,
  changeItems,
  countOf,
  givenOf,
  hasCode,
  isDirty,
  openAddress,
  spotOf,
  type Accepted,
  type Checked,
  type Outgoing,
  type Refusal,
  type StackDetail,
  type StackPlan,
  type StackSaved,
  type StackState,
} from './stack';

export type StackTab = 'file' | 'containers';

export type FileMode = 'whole' | 'changes';

type Busy = 'apply' | 'save' | 'discard' | 'restart' | 'stop' | 'start' | 'delete' | 'remove';

type Power = 'restart' | 'stop' | 'start';

interface CheckResult {
  checked: Checked;
  at: Date;
  unchecked: boolean;
}

const POWER: Record<Power, { func: string; button: string; title: string; text: string }> = {
  restart: {
    func: STACK_RESTART,
    button: KEYS.restart,
    title: KEYS.restartTitle,
    text: KEYS.restartText,
  },
  stop: { func: STACK_STOP, button: KEYS.stop, title: KEYS.stopTitle, text: KEYS.stopText },
  start: { func: STACK_START, button: KEYS.start, title: KEYS.startTitle, text: KEYS.startText },
};

const TONES: Readonly<Record<StackState, string>> = {
  draft: 'muted',
  working: 'warning',
  running: 'success',
  partial: 'warning',
  stopped: 'muted',
  error: 'danger',
  unknown: 'warning',
};

const EDITOR_HEIGHT = 560;

function paramOf(params: Record<string, unknown>, name: string): string | null {
  const value = params[name];
  return typeof value === 'string' && value !== '' ? value : null;
}

@Component({
  selector: 'keel-containers-stack',
  imports: [
    NgTemplateOutlet,
    ReactiveFormsModule,
    PhxDiffComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCodeEditorComponent,
    PhxErrorComponent,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxInputComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxSelectComponent,
    PhxSwitcherComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
    StackAddressesComponent,
    StackChangesComponent,
    StackInputsComponent,
    StackMembersComponent,
  ],
  template: `
    @if (detail()) {
      <ng-container *ngTemplateOutlet="header" />
      <phx-tab-group
        appearance="header"
        [selectedIndex]="tabIndex()"
        (selectedIndexChange)="selectTab($event)"
      >
        <phx-tab [label]="t(keys.tabFile)" icon="file-code">
          @if (tab() === 'file') {
            <ng-container *ngTemplateOutlet="content" />
          }
        </phx-tab>
        <phx-tab [label]="t(keys.tabContainers)" icon="boxes">
          @if (tab() === 'containers') {
            <ng-container *ngTemplateOutlet="content" />
          }
        </phx-tab>
      </phx-tab-group>
    } @else if (isNew) {
      <ng-container *ngTemplateOutlet="content" />
    } @else {
      @if (failure(); as error) {
        @if (error.code === 'not_found') {
          <phx-not-found [title]="describe(error)" [actionLabel]="null" />
        } @else {
          <phx-panel>
            <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="load()" />
          </phx-panel>
        }
      } @else {
        <phx-panel>
          <div class="loading"><phx-loader [size]="24" /></div>
        </phx-panel>
      }
    }

    <ng-template #header>
      <phx-page-header
        compact
        [title]="title()"
        leading="close"
        [tabbed]="detail() !== null"
        (leadingClick)="leave()"
      >
        @if (detail()) {
          <span phxTitleSuffix class="place">{{ kind() }}</span>
        }
        @if (state(); as shown) {
          <span phxActions class="status" [attr.data-tone]="tone()">{{ shown }}</span>
        }
        <div phxToolbar class="buttons">
          @if (showApply()) {
            <button
              phxButton="primary"
              type="button"
              icon="check"
              class="apply"
              [loading]="busy() === 'apply'"
              [disabled]="!canApply()"
              (click)="apply()"
            >
              {{ applyLabel() }}
            </button>
          }
          @if (showSave()) {
            <button
              [phxButton]="showApply() ? 'default' : 'primary'"
              type="button"
              icon="save"
              class="save"
              [loading]="busy() === 'save'"
              [disabled]="busy() !== null || !checkable()"
              (click)="save()"
            >
              {{ t(keys.save) }}
            </button>
          }
          @if (detail(); as saved) {
            @if (dirty()) {
              <button
                phxButton
                type="button"
                icon="undo-2"
                class="discard"
                [disabled]="busy() !== null"
                (click)="discard()"
              >
                {{ t(keys.discard) }}
              </button>
            }
            @if (saved.canRestart) {
              <button
                phxButton
                type="button"
                icon="rotate-cw"
                class="restart"
                [loading]="busy() === 'restart'"
                [disabled]="locked()"
                (click)="power('restart')"
              >
                {{ t(keys.restart) }}
              </button>
            }
            @if (saved.canStop) {
              <button
                phxButton
                type="button"
                icon="power"
                class="stop"
                [loading]="busy() === 'stop'"
                [disabled]="locked()"
                (click)="power('stop')"
              >
                {{ t(keys.stop) }}
              </button>
            }
            @if (saved.canStart) {
              <button
                phxButton
                type="button"
                icon="play"
                class="start"
                [loading]="busy() === 'start'"
                [disabled]="locked()"
                (click)="power('start')"
              >
                {{ t(keys.start) }}
              </button>
            }
            @if (saved.canDelete) {
              <button
                phxIconButton="transparent"
                type="button"
                icon="trash-2"
                class="delete"
                [label]="t(keys.delete)"
                [title]="t(keys.delete)"
                [disabled]="locked()"
                (click)="drop()"
              ></button>
            }
            @if (saved.canRemove) {
              <button
                phxIconButton="transparent"
                type="button"
                icon="trash-2"
                class="remove"
                [label]="t(keys.remove)"
                [title]="t(keys.remove)"
                [disabled]="locked()"
                (click)="remove()"
              ></button>
            }
          }
        </div>
      </phx-page-header>
    </ng-template>

    <ng-template #content>
      <div class="page">
        @if (!detail()) {
          <ng-container *ngTemplateOutlet="header" />
        }

        @if (detail()?.operation) {
          <phx-banner class="working" status="info">
            {{ t(keys.workingText, { server: serverName() }) }}
            <button phxBannerActions phxButton type="button" class="progress" (click)="progress()">
              {{ t(keys.progress) }}
            </button>
          </phx-banner>
        }
        @if (detail()?.error; as words) {
          <phx-banner class="failed" status="danger">{{ words }}</phx-banner>
        }
        @if ((detail() || isNew) && failure(); as error) {
          <phx-banner class="stale" status="warning">
            {{ describe(error) }}
            <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
              {{ t(retry) }}
            </button>
          </phx-banner>
        }
        @if (general().length) {
          <phx-banner class="general" status="danger">
            @for (text of general(); track $index) {
              <span class="line">{{ text }}</span>
            }
          </phx-banner>
        }

        @if (tab() === 'containers' && detail(); as saved) {
          <keel-containers-stack-members [members]="saved.containers" />
        } @else {
          <phx-panel>
            <div class="target">
              @if (detail()) {
                <phx-input
                  class="server"
                  readonly
                  [formControl]="serverShown"
                  [label]="t(keys.server)"
                  [hint]="t(keys.serverFixed, { server: serverName() })"
                  width="full"
                >
                  <phx-icon phxSuffix name="lock" [size]="16" />
                </phx-input>
              } @else {
                <phx-select
                  class="server"
                  [formControl]="form.server"
                  [label]="t(keys.server)"
                  [placeholder]="t(keys.serverPick)"
                  [options]="servers()"
                />
                <phx-input
                  class="name"
                  [formControl]="form.name"
                  [label]="t(keys.name)"
                  required
                  autocomplete="off"
                  [error]="errors().get('name') ?? null"
                  width="full"
                />
              }
            </div>
          </phx-panel>

          @if (refusals().length) {
            <phx-banner class="refusal" status="danger">
              <ul class="refusals">
                @for (refusal of refusals(); track $index) {
                  <li>
                    <span>{{ refusalText(refusal) }}</span>
                    @if (refusal.line > 0 && (refusal.file === null || inForm(refusal.file))) {
                      <button phxButton type="button" class="goto" (click)="goTo(refusal, inputs)">
                        {{ t(keys.goToLine, { line: refusal.line }) }}
                      </button>
                    }
                  </li>
                }
              </ul>
            </phx-banner>
          }
          @if (blocked().length) {
            <phx-banner class="blocked" status="warning">
              @for (message of blocked(); track $index) {
                <span class="line">{{ t(message.key, message.params) }}</span>
              }
            </phx-banner>
          }

          <div class="columns">
            <phx-panel class="source" [title]="t(keys.fileTitle)">
              @if (switchable()) {
                <phx-switcher
                  phxPanelActions
                  class="mode"
                  [options]="modes()"
                  [value]="mode()"
                  [label]="t(keys.modeLabel)"
                  (valueChange)="mode.set($event ?? 'whole')"
                />
              }
              @if (switchable() && mode() === 'changes') {
                <phx-diff
                  [before]="detail()?.appliedFile ?? ''"
                  [after]="form.draft().file"
                  mode="changes"
                  [switcher]="false"
                />
              } @else {
                <phx-code-editor
                  language="yaml"
                  [label]="t(keys.fileTitle)"
                  [height]="height"
                  [formControl]="form.file"
                />
              }
              <p class="quiet checked" role="status">{{ statusText() }}</p>
              @for (note of notes(); track $index) {
                <p class="quiet note">{{ t(keys.note, { line: note.line, text: t(note.key) }) }}</p>
              }
              @if (!detail()) {
                <p class="quiet new-hint">{{ t(keys.fileNew) }}</p>
              }
            </phx-panel>

            <div class="side">
              <keel-containers-stack-changes [checked]="result()?.checked ?? null" />
              @if (detail(); as saved) {
                <keel-containers-stack-addresses [detail]="saved" />
                <keel-containers-stack-members [members]="saved.containers" />
              }
              <keel-containers-stack-inputs
                #inputs
                [form]="form"
                [saved]="detail()"
                [services]="result()?.checked?.services ?? []"
                [missingVariables]="result()?.checked?.missingVariables ?? []"
                [missingFiles]="result()?.checked?.missingFiles ?? []"
                [errors]="errors()"
              />
            </div>
          </div>
        }
      </div>
    </ng-template>
  `,
  styleUrls: ['../shared/tabs.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      overflow-y: auto;
    }
    phx-tab-group {
      flex: 0 0 auto;
    }
    .page {
      display: flex;
      flex-direction: column;
      gap: 16px;
      padding-top: 4px;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .place {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      align-self: center;
    }
    .status {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      min-height: var(--phx-control-height);
      font: var(--phx-text-14);
      white-space: nowrap;
    }
    .status::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .status[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .status[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .status[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    phx-banner {
      display: block;
    }
    .line {
      display: block;
    }
    .target {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 12px;
      align-items: start;
    }
    .refusals {
      display: flex;
      flex-direction: column;
      gap: 12px;
      padding: 0;
      margin: 0;
      list-style: none;
    }
    .refusals li {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: flex-start;
    }
    .columns {
      display: grid;
      grid-template-columns: minmax(0, 1.15fr) minmax(0, 1fr);
      gap: 16px;
      align-items: start;
    }
    .source {
      min-width: 0;
    }
    .side {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    .quiet {
      margin: 8px 0 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    @media (max-width: 960px) {
      .columns,
      .target {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  host: {
    '(window:beforeunload)': 'warnUnsaved($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersStackComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly tasks = inject(KeelTasks);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly params = injectKeelViewContext().params;

  private readonly opened = paramOf(this.params, 'id') ?? paramOf(this.params, 'stack');

  readonly form = new StackForm(() => this.edited());
  protected readonly serverShown = new FormControl('', { nonNullable: true });
  protected readonly isNew = this.opened === null;
  readonly stackId = signal(this.opened);
  readonly detail = signal<StackDetail | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly result = signal<CheckResult | null>(null);
  readonly busy = signal<Busy | null>(null);
  readonly tab = signal<StackTab>('file');
  readonly mode = signal<FileMode>('whole');
  readonly errors = signal<ReadonlyMap<string, string>>(new Map());
  readonly general = signal<string[]>([]);
  private readonly checking = signal(false);
  private readonly checkFailure = signal<string | null>(null);
  protected readonly servers = signal<PhxSelectOption<string>[]>([]);

  private base = 0;
  private checkTurn = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private reading: Promise<void> | null = null;
  private outdated = false;
  private gone = false;
  private persisting = false;
  private savedVersion: number | null = null;

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly height = EDITOR_HEIGHT;

  protected readonly tabIndex = computed(() => (this.tab() === 'file' ? 0 : 1));
  readonly dirty = computed(() => isDirty(this.form.draft(), this.detail()));
  protected readonly checkable = computed(() => {
    const draft = this.form.draft();
    return draft.server !== '' && draft.name.trim() !== '';
  });
  private readonly count = computed(() => countOf(this.result()?.checked ?? null));
  private readonly applyReady = computed(
    () =>
      this.result()?.checked.applicable === true &&
      (this.count() > 0 || this.result()?.checked.unrecorded === true) &&
      this.detail()?.operation == null,
  );
  protected readonly showApply = computed(
    () =>
      this.applyReady() ||
      !this.dirty() ||
      this.detail()?.operation != null ||
      this.result()?.checked.applicable === false,
  );
  protected readonly showSave = computed(() => this.dirty() && !this.applyReady());
  protected readonly canApply = computed(
    () => this.applyReady() && this.busy() === null && this.checkable(),
  );
  protected readonly locked = computed(
    () => this.busy() !== null || this.detail()?.operation != null,
  );
  protected readonly applyLabel = computed(() => this.labelOf(this.count()));
  protected readonly title = computed(() => this.detail()?.name ?? this.t(KEYS.newTitle));
  protected readonly kind = computed(() => {
    const count = this.detail()?.containers.length ?? 0;
    return this.t(count === 1 ? KEYS.kindOne : KEYS.kindMany, { count });
  });
  protected readonly state = computed(() => {
    const detail = this.detail();
    if (detail === null) {
      return null;
    }
    return detail.operation === null && detail.state !== 'working'
      ? this.t(`containers.stack.state.${detail.state}`)
      : this.t(KEYS.working);
  });
  protected readonly tone = computed(() => {
    const detail = this.detail();
    if (detail === null) {
      return 'muted';
    }
    return TONES[detail.operation === null ? detail.state : 'working'];
  });
  protected readonly serverName = computed(() => {
    const detail = this.detail();
    if (detail !== null) {
      return detail.serverName;
    }
    const server = this.form.draft().server;
    return this.servers().find((option) => option.value === server)?.label ?? server;
  });
  protected readonly refusals = computed(() => this.result()?.checked.refusals ?? []);
  protected readonly blocked = computed(() => this.result()?.checked.blocked ?? []);
  protected readonly notes = computed(() => this.result()?.checked.notes ?? []);
  protected readonly switchable = computed(() => this.detail()?.appliedFile != null);
  protected readonly modes = computed<PhxSwitcherOption<FileMode>[]>(() => [
    { value: 'whole', label: this.t(KEYS.whole) },
    { value: 'changes', label: this.t(KEYS.changes) },
  ]);
  protected readonly statusText = computed(() => {
    const server = this.serverName();
    if (this.checking()) {
      return this.t(KEYS.checking);
    }
    const failure = this.checkFailure();
    if (failure !== null) {
      return this.t(KEYS.unchecked, { reason: failure });
    }
    const result = this.result();
    if (result === null || result.checked.refusals.length > 0) {
      return this.detail() === null ? '' : this.t(KEYS.untouched, { server });
    }
    const time = this.dates.format(result.at, {
      hour: '2-digit',
      minute: '2-digit',
      hourCycle: 'h23',
    });
    const text = this.t(KEYS.checked, { time, server });
    return result.unchecked ? `${text} ${this.t(KEYS.onSave)}` : text;
  });

  constructor() {
    if (this.stackId() === null) {
      void this.loadServers();
    } else {
      void this.load();
    }
    invalidations(inject(KeelEvents).dataInvalidate$, () => STACK_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => void this.load());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.load());
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.cancelTimer();
      this.form.wipe();
    });
  }

  load(): Promise<void> {
    if (this.stackId() === null) {
      return Promise.resolve();
    }
    this.outdated = true;
    this.reading ??= this.drain();
    return this.reading;
  }

  selectTab(index: number): void {
    this.tab.set(index === 1 ? 'containers' : 'file');
  }

  async save(): Promise<void> {
    if (this.busy() !== null) {
      return;
    }
    this.busy.set('save');
    try {
      if (await this.persist()) {
        this.toasts.success(this.t(KEYS.saved));
      }
    } finally {
      this.busy.set(null);
      this.openSaved();
    }
  }

  async apply(): Promise<void> {
    if (!this.canApply()) {
      return;
    }
    this.busy.set('apply');
    try {
      if ((this.stackId() === null || this.dirty()) && !(await this.persist())) {
        return;
      }
      await this.confirmPlan(false);
    } finally {
      this.busy.set(null);
      this.openSaved();
    }
  }

  async discard(): Promise<void> {
    const saved = this.detail();
    if (saved === null || this.busy() !== null) {
      return;
    }
    const confirmed = await this.confirms.confirm({
      title: this.t(KEYS.discardTitle),
      text: this.t(KEYS.discardText),
      confirmLabel: this.t(KEYS.discard),
      cancelLabel: this.t(KEYS.cancel),
      destructive: true,
    });
    const latest = this.detail();
    if (!confirmed || latest === null || this.gone) {
      return;
    }
    this.cancelTimer();
    this.clearErrors();
    this.form.adopt(latest);
    this.base = latest.revision;
    await this.preview();
  }

  async power(kind: Power): Promise<void> {
    const saved = this.detail();
    if (saved === null || this.locked()) {
      return;
    }
    const action = POWER[kind];
    const params = { name: saved.name, server: saved.serverName };
    this.busy.set(kind);
    try {
      const confirmed = await this.confirms.confirm({
        title: this.t(action.title, params),
        text: this.t(action.text, params),
        confirmLabel: this.t(action.button),
        cancelLabel: this.t(KEYS.cancel),
        destructive: kind === 'stop',
      });
      if (!confirmed || this.gone) {
        return;
      }
      const answer = await this.call<Accepted>(action.func, { id: saved.id });
      if (answer.ok) {
        void this.follow(answer.data, this.t(action.title, params), action.func);
      } else {
        this.report(answer.error);
      }
      await this.load();
    } finally {
      this.busy.set(null);
    }
  }

  async drop(): Promise<void> {
    const saved = this.detail();
    if (saved === null || !saved.canDelete || this.locked()) {
      return;
    }
    const params = { name: saved.name, server: saved.serverName };
    this.busy.set('delete');
    try {
      const confirmed = await this.confirms.confirm({
        title: this.t(KEYS.deleteTitle, params),
        text: this.t(KEYS.deleteText, params),
        confirmLabel: this.t(KEYS.delete),
        cancelLabel: this.t(KEYS.cancel),
        destructive: true,
      });
      if (!confirmed || this.gone) {
        return;
      }
      const answer = await this.call<{ deleted: number }>(STACK_DELETE, { id: saved.id });
      if (answer.ok) {
        this.depart();
      } else {
        this.report(answer.error);
        await this.load();
      }
    } finally {
      this.busy.set(null);
    }
  }

  async remove(): Promise<void> {
    const saved = this.detail();
    if (saved === null || !saved.canRemove || this.locked()) {
      return;
    }
    const params = { name: saved.name, server: saved.serverName };
    const items = [
      ...saved.containers.map((member) => this.t(KEYS.removeContainers, { name: member.name })),
      ...saved.volumes.map((name) => this.t(KEYS.removeVolumes, { name })),
      this.t(KEYS.removeStored),
    ];
    this.busy.set('remove');
    try {
      const previewed = await this.call<ConfirmPreview>(STACK_REMOVE_PREVIEW, { id: saved.id });
      if (this.gone || !this.element.nativeElement.isConnected) {
        return;
      }
      if (!previewed.ok) {
        this.report(previewed.error);
        return;
      }
      const { banner, banner_status: bannerStatus, option } = previewed.data;
      const answered = await this.confirms.open({
        title: this.t(KEYS.removeTitle, params),
        text: this.t(KEYS.removeText, params),
        items,
        itemsShown: items.length,
        itemsWrap: true,
        ...(banner ? { banner, bannerStatus: bannerStatus ?? 'info' } : {}),
        input: { label: this.t(KEYS.removeType, params), expected: saved.name },
        confirmLabel: this.t(KEYS.remove),
        cancelLabel: this.t(KEYS.cancel),
        destructive: true,
      }).afterClosed;
      if (!answered.confirmed || this.gone) {
        return;
      }
      const answer = await this.call<Accepted>(STACK_REMOVE, {
        id: saved.id,
        ...(banner && option ? { [option.param]: true } : {}),
      });
      if (!answer.ok) {
        this.report(answer.error);
        await this.load();
        return;
      }
      void this.follow(answer.data, this.t(KEYS.removeTitle, params), STACK_REMOVE);
      if (!this.gone) {
        this.depart();
      }
    } finally {
      this.busy.set(null);
    }
  }

  progress(): void {
    const saved = this.detail();
    if (saved?.operation) {
      this.tasks.open(saved.operation.task);
    }
  }

  async leave(): Promise<void> {
    if (this.dirty()) {
      const confirmed = await this.confirms.confirm({
        title: this.t(KEYS.leaveTitle),
        text: this.t(KEYS.leaveText),
        confirmLabel: this.t(KEYS.leaveConfirm),
        cancelLabel: this.t(KEYS.leaveStay),
        destructive: true,
      });
      if (!confirmed) {
        return;
      }
    }
    this.depart();
  }

  unsaved(): boolean {
    return this.dirty();
  }

  protected warnUnsaved(event: Event): void {
    if (this.dirty()) {
      event.preventDefault();
    }
  }

  protected inForm(file: string): boolean {
    return this.form.draft().files.some((row) => row.name.trim() === file);
  }

  protected goTo({ file, line }: Refusal, inputs: StackInputsComponent): void {
    if (file !== null) {
      inputs.reveal(file, line);
      return;
    }
    this.mode.set('whole');
    afterNextRender(
      () => {
        const editor = this.element.nativeElement.querySelector<HTMLElement>('phx-code-editor');
        if (editor !== null) {
          const last = this.form.file.value.split('\n').length;
          void goToLine(editor, Math.min(line, last));
        }
      },
      { injector: this.injector },
    );
  }

  protected refusalText(refusal: Refusal): string {
    const text = this.t(refusal.key, refusal.params);
    if (refusal.file !== null) {
      return this.t(KEYS.refusalFile, { file: refusal.file, line: refusal.line, text });
    }
    return refusal.line > 0 ? this.t(KEYS.refusalLine, { line: refusal.line, text }) : text;
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private labelOf(count: number): string {
    if (count === 0) {
      return this.t(KEYS.apply);
    }
    return this.t(count === 1 ? KEYS.applyOne : KEYS.applyMany, { count });
  }

  private call<T>(func: string, params: object) {
    return answerOf<T>(this.client, func, params);
  }

  private async drain(): Promise<void> {
    try {
      while (this.outdated && !this.gone) {
        this.outdated = false;
        const answer = await this.call<StackDetail>(STACK_GET, { id: this.stackId() });
        if (this.gone) {
          return;
        }
        if (answer.ok) {
          this.failure.set(null);
          this.settle(answer.data);
        } else {
          this.failure.set(answer.error);
          if (answer.error.code === 'not_found') {
            this.detail.set(null);
          }
        }
      }
    } finally {
      this.reading = null;
    }
  }

  private settle(detail: StackDetail): void {
    const previous = this.detail();
    const clean = !isDirty(this.form.draft(), previous);
    this.detail.set(detail);
    this.serverShown.setValue(detail.serverName);
    if (clean) {
      if (isDirty(this.form.draft(), detail)) {
        this.form.adopt(detail);
      }
      this.base = detail.revision;
    }
    if (this.persisting) {
      return;
    }
    if (!this.dirty()) {
      void this.preview();
    } else if (previous?.operation && detail.operation === null) {
      void this.check();
    }
  }

  private async loadServers(): Promise<void> {
    const answer = await this.call<{ data: PhxSelectOption<string>[] }>(SERVER_OPTIONS, {
      limit: SERVERS_PAGE,
    });
    if (this.gone) {
      return;
    }
    if (!answer.ok) {
      this.general.set([this.describe(answer.error)]);
      return;
    }
    this.servers.set(answer.data.data.map(({ value, label }) => ({ value, label })));
    if (answer.data.data.length === 1) {
      this.form.server.setValue(answer.data.data[0].value);
    }
    await this.check();
  }

  private edited(): void {
    this.checkTurn += 1;
    this.cancelTimer();
    this.clearErrors();
    this.checking.set(this.checkable());
    this.timer = setTimeout(() => void this.check(), CHECK_DELAY_MS);
  }

  private cancelTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private clearErrors(): void {
    this.errors.set(new Map());
    this.general.set([]);
    this.checkFailure.set(null);
  }

  private async check(): Promise<void> {
    this.cancelTimer();
    const turn = ++this.checkTurn;
    if (!this.checkable() || this.gone) {
      this.checking.set(false);
      this.result.set(null);
      return;
    }
    const sent = givenOf(this.form.draft(), this.detail(), true);
    const id = this.stackId();
    this.checking.set(true);
    const answer = await this.call<Checked>(STACK_CHECK, {
      ...sent.given,
      ...(id === null ? {} : { stack: id }),
    });
    if (turn !== this.checkTurn || this.gone) {
      return;
    }
    this.checking.set(false);
    if (answer.ok) {
      this.checkFailure.set(null);
      this.result.set({ checked: answer.data, at: new Date(), unchecked: sent.unchecked });
    } else {
      this.result.set(null);
      this.show(answer.error, sent);
      this.checkFailure.set(this.describe(answer.error));
    }
  }

  private async preview(): Promise<void> {
    const id = this.stackId();
    if (id === null) {
      return;
    }
    this.cancelTimer();
    const turn = ++this.checkTurn;
    const answer = await this.call<StackPlan>(STACK_PLAN, { id });
    if (turn !== this.checkTurn || this.gone) {
      return;
    }
    this.checking.set(false);
    if (answer.ok) {
      this.checkFailure.set(null);
      this.result.set({ checked: answer.data.checked, at: new Date(), unchecked: false });
    } else {
      this.result.set(null);
      this.checkFailure.set(this.describe(answer.error));
    }
  }

  private async persist(): Promise<boolean> {
    const id = this.stackId();
    const version = this.form.version();
    const sent = givenOf(this.form.draft(), this.detail(), false);
    this.cancelTimer();
    this.checkTurn += 1;
    this.checking.set(false);
    this.clearErrors();
    const answer = await this.call<StackSaved>(STACK_SAVE, {
      ...sent.given,
      ...(id === null ? {} : { stack: id, revision: this.base }),
    });
    if (this.gone) {
      return false;
    }
    if (!answer.ok) {
      this.show(answer.error, sent);
      if (this.general().length === 0) {
        this.general.set([this.describe(answer.error)]);
      }
      this.report(answer.error);
      return false;
    }
    this.stackId.set(answer.data.id);
    this.base = answer.data.revision;
    this.persisting = true;
    await this.load();
    this.persisting = false;
    const untouched = version === this.form.version();
    this.savedVersion = untouched ? version : null;
    const detail = this.detail();
    if (this.gone || detail === null || this.failure() !== null) {
      return false;
    }
    if (!untouched) {
      void this.check();
      return false;
    }
    this.form.adopt(detail);
    this.savedVersion = this.form.version();
    this.base = detail.revision;
    this.checkTurn += 1;
    this.result.set({ checked: answer.data.checked, at: new Date(), unchecked: false });
    return true;
  }

  private openSaved(): void {
    const id = this.stackId();
    const untouched = this.savedVersion === this.form.version();
    this.savedVersion = null;
    if (!this.isNew || !untouched || id === null || this.gone) {
      return;
    }
    this.cancelTimer();
    this.form.wipe();
    void this.navigation.screen({ screen: STACK_GET, params: { id } });
  }

  private async confirmPlan(moved: boolean): Promise<void> {
    const saved = this.detail();
    if (saved === null) {
      return;
    }
    const turn = ++this.checkTurn;
    const answer = await this.call<StackPlan>(STACK_PLAN, { id: saved.id });
    if (this.gone) {
      return;
    }
    if (!answer.ok) {
      this.report(answer.error);
      return;
    }
    const { plan, revision, checked } = answer.data;
    if (revision !== this.base) {
      this.toasts.danger(this.t('containers.stack.error.changed', { name: saved.name }));
      await this.load();
      return;
    }
    if (turn === this.checkTurn) {
      this.checking.set(false);
      this.result.set({ checked, at: new Date(), unchecked: false });
    }
    if (plan === null) {
      return;
    }
    const count = countOf(checked);
    const silent = count === 0;
    if (silent && !checked.unrecorded) {
      this.toasts.success(this.t(KEYS.applyNothing));
      return;
    }
    const shown = this.element.nativeElement.isConnected;
    if (!silent && !(shown && (await this.confirmed(saved, checked, moved)))) {
      return;
    }
    const agreed = !silent && checked.opens.length > 0;
    const applied = await this.call<Accepted>(STACK_APPLY, {
      id: saved.id,
      revision,
      plan,
      ...(agreed ? { open: true } : {}),
    });
    if (this.gone) {
      return;
    }
    if (applied.ok) {
      void this.follow(applied.data, this.t(KEYS.applyTitle, { name: saved.name }), STACK_APPLY);
    } else if (hasCode(applied.error, PLAN_CHANGED) && !(silent && moved)) {
      await this.confirmPlan(true);
      return;
    } else if (hasCode(applied.error, NOTHING_TO_DO)) {
      this.toasts.success(this.t(KEYS.applyNothing));
    } else {
      this.report(applied.error);
    }
    await this.load();
  }

  private async confirmed(saved: StackDetail, checked: Checked, moved: boolean): Promise<boolean> {
    const items = changeItems(
      checked,
      (key, params) => this.t(key, params),
      this.dates.locale(),
    ).map((item) => (item.text === null ? item.title : `${item.title}. ${item.text}`));
    const warnings = [
      ...(moved ? [this.t(KEYS.applyMoved)] : []),
      ...(checked.opens.length > 0
        ? [this.t(KEYS.applyOpens, { address: checked.opens.map(openAddress).join(', ') })]
        : []),
    ];
    const answered = await this.confirms.open({
      title: this.t(KEYS.applyTitle, { name: saved.name }),
      text: this.t(KEYS.applyText, { server: saved.serverName }),
      items,
      itemsShown: items.length,
      itemsWrap: true,
      ...(warnings.length > 0
        ? { banner: warnings.join('. '), bannerStatus: 'warning' as const }
        : {}),
      confirmLabel: this.labelOf(countOf(checked)),
      cancelLabel: this.t(KEYS.cancel),
    }).afterClosed;
    return answered.confirmed && !this.gone;
  }

  private async follow(
    accepted: { task: { id: string } },
    title: string,
    func: string,
  ): Promise<void> {
    await this.tasks.follow(accepted, { title, func });
    if (!this.gone) {
      void this.load();
    }
  }

  private show(error: CallError, sent: Outgoing): void {
    const spots = new Map<string, string>();
    const general: string[] = [];
    for (const field of error.fields ?? []) {
      const key = field.key ?? field.code;
      const text = key ? this.t(key, field.params) : this.describe(error);
      const spot = spotOf(field.path);
      if (spot.list === null) {
        spots.set(spot.part, text);
        general.push(text);
        continue;
      }
      const at = sent[spot.list][spot.index];
      const row = this.form[spot.list]()[at];
      if (row === undefined) {
        general.push(text);
        continue;
      }
      spots.set(`${spot.list}:${row.rid}:${spot.part}`, text);
      general.push(`${row.name.value}: ${text}`);
    }
    this.errors.set(spots);
    this.general.set(general);
  }

  private report(error: CallError): void {
    this.toasts.danger(this.describe(error), { title: this.title() });
  }

  private depart(): void {
    this.cancelTimer();
    this.form.wipe();
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.screen({ screen: STACK_LIST, params: {}, agreed: true });
      return;
    }
    this.navigation.leave();
  }
}
