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
  type Signal,
} from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelClient, KeelDates, KeelI18n } from '@globalart/keel/client';
import { KeelFindingsComponent, newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import {
  DONE_KEY,
  EMPTY_VALUE,
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxConfirmService,
  PhxErrorComponent,
  PhxFieldErrorComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPanelComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
  PhxToastService,
  PhxCommandLineComponent,
} from '@globalart/phoenix-ui';
import { merge } from 'rxjs';
import { KubeChecksComponent } from '../cluster-connect/checks.component';
import {
  CHOICE_ERROR,
  CLUSTER_MANIFEST,
  KEYS,
  KubeFileIntake,
  NAME_MAX,
  NO_REFUSAL,
  ask,
  callErrorOf,
  checkLines,
  chosenContext,
  placedTexts,
  refusalOf,
  revealRefusal,
  type CheckState,
  type Checked,
  type ContextRow,
  type Manifest,
  type Reach,
  type Refusal,
  type Rights,
} from '../cluster-connect/connect';
import { KubeContextsComponent } from '../cluster-connect/contexts.component';
import { KubeManifestComponent } from '../cluster-connect/manifest.component';
import { KubeSecretComponent } from '../cluster-connect/secret.component';
import { CLUSTER_EDIT, CLUSTER_OVERVIEW } from '../cluster/cluster';
import { CERTIFICATE } from '../cluster/format';
import { KubeNamespaceList, READS_KEYS, readsOf, type ReadMode } from '../shared/namespaces';
import { KubeNamespacesComponent } from '../shared/namespaces.component';
import { KubeReadsComponent } from '../shared/reads.component';
import {
  CLUSTER_EDIT_CHECK,
  CLUSTER_GET,
  EDIT_KEYS,
  EDIT_PLACES,
  EDIT_TITLE,
  FULL_ROLE,
  changed,
  complete,
  draftParams,
  shownPlaces,
  storedReads,
  type Connection,
  type Draft,
  type EditPlace,
  type Edited,
  type KeyChoice,
  type Keeping,
} from './edit';

type Section = 'may' | 'reads';

function textControl(): FormControl<string> {
  return new FormControl('', { nonNullable: true });
}

function watched<T>(control: FormControl<T>): Signal<T> {
  return toSignal(control.valueChanges, { initialValue: control.value });
}

@Component({
  selector: 'keel-kube-cluster-edit',
  imports: [
    ReactiveFormsModule,
    KeelFindingsComponent,
    KubeChecksComponent,
    PhxCommandLineComponent,
    KubeContextsComponent,
    KubeManifestComponent,
    KubeNamespacesComponent,
    KubeReadsComponent,
    KubeSecretComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxErrorComponent,
    PhxFieldErrorComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPanelComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
  ],
  template: `
    @if (stored(); as cluster) {
      <phx-form-sheet
        #sheet
        [title]="cluster.name"
        [closable]="true"
        [loading]="saving()"
        [canClose]="canClose"
        (closed)="leave()"
        (submitted)="save()"
      >
        <div class="sheet">
          @if (outcome(); as done) {
            <phx-banner class="saved" status="success">{{ t(keys.saved) }}</phx-banner>
            @if (done.cleanupCommand.length) {
              <phx-form-row [label]="t(keys.removeOld)" data-field="cleanup">
                <div class="cell">
                  <div class="commands">
                    @for (notice of done.notices; track $index) {
                      <p class="notice">{{ notice }}</p>
                    }
                    @for (command of done.cleanupCommand; track $index) {
                      <phx-command-line
                        wrap
                        class="cleanup-command"
                        [text]="command"
                        [label]="t(keys.removeOld)"
                        [copyLabel]="t(connect.copyCommand)"
                      />
                    }
                  </div>
                </div>
              </phx-form-row>
            }
            @if (done.manifest !== null) {
              <phx-form-row [label]="t(connect.file)" data-field="manifest">
                <div class="cell">
                  <keel-kube-manifest [control]="manifest" [fresh]="true" />
                </div>
              </phx-form-row>
              <phx-form-row [label]="t(connect.apply)">
                <div class="cell">
                  <phx-command-line
                    wrap
                    class="apply-command"
                    [text]="done.applyCommand ?? ''"
                    [label]="t(connect.apply)"
                    [copyLabel]="t(connect.copyCommand)"
                  />
                  @if (done.customKnown === false) {
                    <phx-banner class="custom-unknown" status="warning">
                      {{ t(keys.customUnknown) }}
                    </phx-banner>
                  }
                </div>
              </phx-form-row>
            }
            <div class="buttons">
              <button phxButton="primary" type="button" class="done" (click)="leave()">
                {{ t(keys.done) }}
              </button>
            </div>
          } @else {
            @if (refusal().general.length) {
              <keel-findings class="general" [findings]="refusal().general" />
            }

            <div class="rows">
              <phx-form-row [label]="t(keys.name)" required data-field="name">
                <div class="cell">
                  <phx-input
                    [formControl]="name"
                    [maxlength]="nameMax"
                    required
                    autocomplete="off"
                    [error]="errors().name ?? null"
                    width="full"
                  />
                  <p class="help">{{ t(keys.nameHint) }}</p>
                </div>
              </phx-form-row>

              <phx-form-row
                [label]="t(keys.address)"
                [required]="choiceValue() !== 'file'"
                data-field="server"
              >
                <div class="cell">
                  @if (choiceValue() === 'file') {
                    <p class="address">{{ fileAddress() ?? empty }}</p>
                    <p class="help">{{ t(connect.addressFromFile) }}</p>
                  } @else {
                    <phx-input
                      [formControl]="server"
                      required
                      autocomplete="off"
                      [error]="errors().server ?? null"
                      width="full"
                    />
                    <p class="help">{{ t(keys.addressHint) }}</p>
                  }
                </div>
              </phx-form-row>

              <phx-form-row [label]="t(keys.authority)" data-field="authority">
                <div class="cell">
                  <phx-radio-group [formControl]="authority" [label]="t(keys.authority)">
                    <div class="choice" data-choice="keep">
                      <phx-radio
                        value="keep"
                        [label]="t(keys.authorityKeep)"
                        [describedBy]="authorityUntil() ? 'kube-edit-authority-until' : null"
                      />
                      @if (authorityUntil(); as until) {
                        <span class="under" id="kube-edit-authority-until">{{ until }}</span>
                      }
                    </div>
                    <div class="choice" data-choice="new">
                      <phx-radio value="new" [label]="t(keys.authorityNew)" />
                    </div>
                  </phx-radio-group>
                </div>
              </phx-form-row>

              @if (authorityValue() === 'new') {
                <phx-form-row [label]="t(keys.certificate)" required data-field="certificate">
                  <div class="cell">
                    <phx-input
                      class="certificate"
                      multiline
                      [rows]="6"
                      [maxRows]="12"
                      [formControl]="certificate"
                      required
                      autocomplete="off"
                      spellcheck="false"
                      [error]="errors().certificate ?? null"
                      width="full"
                    />
                    <p class="help">{{ t(keys.certificateHint) }}</p>
                  </div>
                </phx-form-row>
              }

              <phx-form-row [label]="t(keys.key)" data-field="key">
                <div class="cell">
                  <div class="stack">
                    <phx-radio-group [formControl]="choice" [label]="t(keys.key)">
                      <div class="choice" data-choice="keep">
                        <phx-radio
                          value="keep"
                          [label]="t(keys.keyKeep)"
                          [disabled]="authorityValue() === 'new'"
                          [describedBy]="authorityValue() === 'new' ? 'kube-edit-key-needed' : null"
                        />
                      </div>
                      <div class="choice" data-choice="token">
                        <phx-radio value="token" [label]="t(keys.keyToken)" />
                      </div>
                      <div class="choice" data-choice="file">
                        <phx-radio value="file" [label]="t(keys.keyFile)" />
                      </div>
                    </phx-radio-group>
                    @if (authorityValue() === 'new') {
                      <p class="needed" id="kube-edit-key-needed">{{ t(keys.keyNeeded) }}</p>
                    }
                    @if (errors().key; as error) {
                      <phx-field-error [text]="error" />
                    }
                  </div>
                  <p class="help">{{ t(keys.keyHint) }}</p>
                </div>
              </phx-form-row>

              @if (choiceValue() === 'token') {
                <phx-form-row [label]="t(connect.showToken)" data-field="token-command">
                  <div class="cell">
                    @if (tokenFailure(); as error) {
                      <phx-error
                        [text]="describe(error)"
                        [retryLabel]="t(retry)"
                        (retry)="loadTokenCommand()"
                      />
                    } @else {
                      <phx-command-line
                        wrap
                        class="token-command"
                        [text]="tokenCommand() ?? ''"
                        [label]="t(connect.showToken)"
                        [copyLabel]="t(connect.copyCommand)"
                      />
                    }
                    <p class="help">{{ t(connect.showTokenHint) }}</p>
                  </div>
                </phx-form-row>
                <phx-form-row [label]="t(connect.answer)" required data-field="answer">
                  <div class="cell">
                    <keel-kube-secret
                      kind="answer"
                      [control]="answer"
                      [error]="errors().answer ?? null"
                    />
                    <p class="help">{{ t(connect.answerHint) }}</p>
                  </div>
                </phx-form-row>
              }

              @if (choiceValue() === 'file') {
                <phx-form-row [label]="t(connect.kubeconfig)" required data-field="kubeconfig">
                  <div class="cell">
                    <keel-kube-secret
                      kind="kubeconfig"
                      [control]="kubeconfig"
                      [error]="errors().kubeconfig ?? null"
                      [choose]="t(connect.chooseFile)"
                      (picked)="pickFile($event)"
                    />
                    <p class="help">{{ t(connect.kubeconfigHint) }}</p>
                  </div>
                </phx-form-row>
                @if (listed().length) {
                  <phx-form-row [label]="t(connect.context)" data-field="context">
                    <div class="cell">
                      <keel-kube-contexts
                        [control]="context"
                        [rows]="listed()"
                        [label]="t(connect.context)"
                        [error]="errors().context ?? null"
                      />
                      @if (mustChoose()) {
                        <p class="help">{{ t(choiceError) }}</p>
                      }
                    </div>
                  </phx-form-row>
                } @else {
                  @if (errors().context; as error) {
                    <phx-field-error data-field="context" [text]="error" />
                  }
                }
              }
            </div>

            <phx-form-section
              [title]="t(connect.may)"
              [open]="isOpen('may')"
              (openChange)="setOpen('may', $event)"
            >
              <phx-form-row [label]="t(keys.access)" data-field="access">
                <div class="cell">
                  <phx-radio-group [formControl]="access" [label]="t(keys.access)">
                    <div class="choice" data-choice="view">
                      <phx-radio value="view" [label]="t(keys.accessView)" />
                    </div>
                    <div class="choice" data-choice="work">
                      <phx-radio value="work" [label]="t(keys.accessWork)" />
                    </div>
                    <div class="choice" data-choice="full">
                      <phx-radio
                        value="full"
                        [label]="t(keys.accessFull)"
                        describedBy="kube-edit-full-role"
                      />
                      <span class="under" id="kube-edit-full-role">{{ fullRole }}</span>
                    </div>
                  </phx-radio-group>
                  @if (working()) {
                    <p class="help work">{{ t(connect.workHint) }}</p>
                  }
                  @if (commanded()) {
                    <p class="help">{{ t(keys.accessHint) }}</p>
                  }
                </div>
              </phx-form-row>
              <phx-form-row [label]="t(keys.scope)" data-field="scope">
                <div class="cell">
                  <phx-radio-group [formControl]="scope" [label]="t(keys.scope)">
                    <div class="choice" data-choice="all">
                      <phx-radio value="all" [label]="t(keys.scopeAll)" />
                    </div>
                    <div class="choice" data-choice="named">
                      <phx-radio value="named" [label]="t(keys.scopeNamed)" />
                    </div>
                  </phx-radio-group>
                </div>
              </phx-form-row>
              @if (scopeValue() === 'named') {
                <phx-form-row [label]="t(connect.namespaces)" required data-field="namespaces">
                  <div class="cell">
                    <keel-kube-namespaces
                      [formControl]="namespaces"
                      [label]="t(connect.namespaces)"
                      [choices]="list.choices()"
                      [busy]="list.busy()"
                      [reason]="listReason()"
                      [error]="errors().namespaces ?? null"
                      [partial]="list.partial()"
                      [total]="list.total()"
                      (sought)="list.seek($event)"
                    />
                    <p class="help">{{ t(connect.namespacesHint) }}</p>
                  </div>
                </phx-form-row>
              }
              <phx-form-row [label]="t(connect.secrets)" data-field="secrets">
                <div class="cell">
                  <div class="toggle">
                    <phx-checkbox [formControl]="secrets" [label]="t(connect.secretsShow)" />
                  </div>
                </div>
              </phx-form-row>
              @if (warned()) {
                <phx-banner class="warning" status="warning">
                  {{ t(connect.secretsWarning) }}
                </phx-banner>
              }
              <phx-form-row [label]="t(connect.terminal)" data-field="terminal">
                <div class="cell">
                  <div class="toggle">
                    <phx-checkbox [formControl]="terminal" [label]="t(connect.terminalShow)" />
                  </div>
                  <p class="help">{{ t(connect.terminalHint) }}</p>
                </div>
              </phx-form-row>
              @if (terminalValue()) {
                <phx-banner class="warning terminal" status="warning">
                  {{ t(connect.terminalWarning) }}
                </phx-banner>
              }
            </phx-form-section>

            <phx-form-section
              [title]="t(reading.title)"
              [open]="isOpen('reads')"
              (openChange)="setOpen('reads', $event)"
            >
              <keel-kube-reads
                [edited]="true"
                [modeControl]="readMode"
                [namesControl]="readNames"
                [mode]="readModeValue()"
                [chosen]="readNamesValue()"
                [choices]="list.choices()"
                [limit]="readLimit()"
                [busy]="list.busy()"
                [reason]="listReason()"
                [error]="errors().reads ?? null"
                [partial]="list.partial()"
                [total]="list.total()"
                (sought)="list.seek($event)"
              />
            </phx-form-section>

            <div class="buttons actions">
              <button
                phxButton="primary"
                type="button"
                class="save"
                [loading]="saving()"
                [disabled]="!savable()"
                (click)="save()"
              >
                {{ t(keys.submit) }}
              </button>
              <button
                phxButton
                type="button"
                class="check"
                [loading]="running()"
                [disabled]="!checkable()"
                (click)="check()"
              >
                {{ t(keys.checkOnly) }}
              </button>
              <button
                phxButton
                type="button"
                class="cancel"
                [disabled]="saving()"
                (click)="sheet.requestClose()"
              >
                {{ t(connect.cancel) }}
              </button>
            </div>

            @if (checking()) {
              <keel-kube-checks [lines]="lines()" [busy]="running()" />
            }
          }
        </div>
      </phx-form-sheet>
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
  `,
  styleUrls: ['../shared/form.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    phx-form-sheet {
      flex: 0 1 auto;
      min-height: 0;
    }
    .sheet {
      --phx-form-row-gap: 12px;
    }
    .rows,
    .stack,
    .commands {
      display: flex;
      flex-direction: column;
      min-width: 0;
    }
    .rows {
      gap: var(--phx-form-row-gap);
    }
    .stack,
    .commands {
      gap: 8px;
    }
    phx-form-section {
      padding-top: 14px;
      border-top: 1px solid var(--phx-line);
    }
    phx-radio-group {
      gap: 8px;
      min-width: 0;
      padding-block: calc((var(--phx-control-height) - 18px) / 2);
    }
    .choice {
      display: flex;
      flex-direction: column;
    }
    .under {
      padding-left: 26px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .certificate ::ng-deep textarea {
      font: var(--phx-mono-14);
    }
    .needed {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .notice {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .actions {
      margin-top: 4px;
    }
    div.loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
  `,
  host: {
    'data-view': 'kube.cluster.edit',
    '(window:beforeunload)': 'holdUnload($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeClusterEditComponent {
  readonly keys = EDIT_KEYS;
  readonly connect = KEYS;
  readonly retry = RETRY_KEY;
  readonly choiceError = CHOICE_ERROR;
  readonly nameMax = NAME_MAX;
  readonly empty = EMPTY_VALUE;
  readonly fullRole = FULL_ROLE;

  readonly name = textControl();
  readonly server = textControl();
  readonly authority = new FormControl<Keeping>('keep', { nonNullable: true });
  readonly certificate = textControl();
  readonly choice = new FormControl<KeyChoice>('keep', { nonNullable: true });
  readonly answer = textControl();
  readonly kubeconfig = textControl();
  readonly context = textControl();
  readonly access = new FormControl<Rights>('view', { nonNullable: true });
  readonly scope = new FormControl<Reach>('all', { nonNullable: true });
  readonly namespaces = new FormControl<string[]>([], { nonNullable: true });
  readonly secrets = new FormControl(false, { nonNullable: true });
  readonly terminal = new FormControl(false, { nonNullable: true });
  readonly readMode = new FormControl<ReadMode>('all', { nonNullable: true });
  readonly readNames = new FormControl<string[]>([], { nonNullable: true });
  readonly manifest = textControl();
  readonly reading = READS_KEYS;

  readonly authorityValue = watched(this.authority);
  readonly choiceValue = watched(this.choice);
  readonly scopeValue = watched(this.scope);
  readonly readModeValue = watched(this.readMode);
  readonly readNamesValue = watched(this.readNames);
  readonly terminalValue = watched(this.terminal);

  private readonly heldName = watched(this.name);
  private readonly heldServer = watched(this.server);
  private readonly heldCertificate = watched(this.certificate);
  private readonly heldAnswer = watched(this.answer);
  private readonly heldKubeconfig = watched(this.kubeconfig);
  private readonly heldContext = watched(this.context);
  private readonly heldAccess = watched(this.access);
  private readonly heldNamespaces = watched(this.namespaces);
  private readonly heldSecrets = watched(this.secrets);

  private readonly viewContext = injectKeelViewContext();
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly destroyRef = inject(DestroyRef);
  private readonly id = String(this.viewContext.params['id'] ?? '');
  readonly list = new KubeNamespaceList(this.client, this.id);

  private readonly heldStored = signal<Connection | null>(null);
  private readonly heldFailure = signal<CallError | null>(null);
  private readonly heldOutcome = signal<Edited | null>(null);
  private readonly heldRefusal = signal<Refusal<EditPlace>>(NO_REFUSAL);
  private readonly contexts = signal<ContextRow[] | null>(null);
  private readonly checkState = signal<CheckState>({ phase: 'idle' });
  private readonly heldSaving = signal(false);
  private readonly heldSaved = signal(false);
  private readonly heldTokenCommand = signal<string | null>(null);
  private readonly heldTokenFailure = signal<CallError | null>(null);
  private readonly folded = signal<Partial<Record<Section, boolean>>>({});

  private readonly files = new KubeFileIntake(
    (text) => {
      this.heldRefusal.set(NO_REFUSAL);
      this.kubeconfig.setValue(text);
    },
    (key) => this.refuseFile(key),
  );

  private checkSequence = 0;
  private tokenAsked = false;
  private keyForced = false;
  private idempotencyKey: string | null = null;
  private gone = false;

  readonly stored = this.heldStored.asReadonly();
  readonly failure = this.heldFailure.asReadonly();
  readonly outcome = this.heldOutcome.asReadonly();
  readonly refusal = this.heldRefusal.asReadonly();
  readonly saving = this.heldSaving.asReadonly();
  readonly tokenCommand = this.heldTokenCommand.asReadonly();
  readonly tokenFailure = this.heldTokenFailure.asReadonly();

  private readonly draft = computed<Draft>(() => ({
    choice: this.choiceValue(),
    authority: this.authorityValue(),
    server: this.heldServer(),
    certificate: this.heldCertificate(),
    answer: this.heldAnswer(),
    kubeconfig: this.heldKubeconfig(),
    context: this.heldContext(),
    access: this.heldAccess(),
    scope: this.scopeValue(),
    namespaces: this.heldNamespaces(),
    secrets: this.heldSecrets(),
    terminal: this.terminalValue(),
    reads: readsOf(this.readModeValue(), this.readNamesValue()),
  }));

  readonly readLimit = computed(() => {
    const { access, scope, namespaces } = this.draft();
    return access === 'view' && scope === 'named' && namespaces.length > 0 ? namespaces : null;
  });
  readonly listReason = computed(() => {
    const failure = this.list.failure();
    return failure === null
      ? null
      : this.t(READS_KEYS.unlisted, { reason: this.describe(failure) });
  });
  readonly running = computed(() => this.checkState().phase === 'running');
  readonly checking = computed(() => this.checkState().phase !== 'idle');
  readonly lines = computed(() => {
    const { access, scope, namespaces, secrets, terminal } = this.draft();
    const names = scope === 'named' ? namespaces : [];
    return checkLines({ access, namespaces: names, secrets, terminal }, this.checkState());
  });
  readonly checkable = computed(() => !this.saving() && !this.running() && complete(this.draft()));
  readonly savable = computed(
    () =>
      !this.saving() &&
      !this.heldSaved() &&
      this.heldName().trim() !== '' &&
      complete(this.draft()),
  );
  readonly commanded = computed(
    () => (this.stored()?.ownAccount ?? false) || this.choiceValue() === 'token',
  );
  protected readonly working = computed(() => this.heldAccess() === 'work');
  readonly warned = computed(() => {
    const stored = this.stored();
    const { access, secrets } = this.draft();
    return (
      stored !== null &&
      access !== 'view' &&
      (access !== stored.access || secrets !== stored.secrets)
    );
  });
  readonly authorityUntil = computed(() => {
    const until = this.stored()?.authorityUntil;
    return until
      ? this.t(EDIT_KEYS.authorityUntil, { date: this.dates.format(until, CERTIFICATE) })
      : null;
  });
  readonly listed = computed(() => {
    const rows = this.contexts() ?? [];
    return rows.length > 1 || rows.some((row) => row.reasons.length > 0) ? rows : [];
  });
  readonly fileAddress = computed(() => {
    const state = this.checkState();
    const checked = state.phase === 'done' ? state.server : null;
    return checked ?? chosenContext(this.contexts() ?? [], this.heldContext())?.server ?? null;
  });
  readonly mustChoose = computed(
    () => this.heldContext() === '' && this.listed().length > 1 && !this.refusal().placed.context,
  );
  readonly errors = computed<Partial<Record<EditPlace, string>>>(() =>
    placedTexts(this.refusal().placed, EDIT_PLACES, (key, params) => this.t(key, params)),
  );

  readonly canClose = (): boolean | Promise<boolean> =>
    !this.unsaved() ||
    this.confirms.confirm({
      title: this.t(EDIT_KEYS.leaveTitle),
      text: this.t(EDIT_KEYS.leaveText),
      confirmLabel: this.t(EDIT_KEYS.leaveConfirm),
      cancelLabel: this.t(EDIT_KEYS.leaveStay),
      destructive: true,
    });

  constructor() {
    merge(
      this.server.valueChanges,
      this.authority.valueChanges,
      this.certificate.valueChanges,
      this.choice.valueChanges,
      this.answer.valueChanges,
      this.context.valueChanges,
      this.access.valueChanges,
      this.scope.valueChanges,
      this.namespaces.valueChanges,
      this.secrets.valueChanges,
      this.terminal.valueChanges,
      this.readMode.valueChanges,
      this.readNames.valueChanges,
    )
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.dropCheck());
    merge(this.scope.valueChanges, this.readMode.valueChanges)
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        if (this.scope.value === 'named' || this.readMode.value !== 'all') {
          this.list.ensure();
        }
      });
    this.kubeconfig.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
      this.files.forget();
      this.contexts.set(null);
      this.context.setValue('');
      this.dropCheck();
    });
    this.name.valueChanges
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.heldRefusal.set(NO_REFUSAL));
    this.choice.valueChanges.pipe(takeUntilDestroyed()).subscribe((choice) => {
      if (choice === 'token' && !this.tokenAsked) {
        this.loadTokenCommand();
      }
    });
    this.authority.valueChanges.pipe(takeUntilDestroyed()).subscribe((authority) => {
      this.followAuthority(authority);
    });
    this.destroyRef.onDestroy(() => {
      this.gone = true;
      this.list.destroy();
      this.wipe();
    });
    this.load();
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  isOpen(section: Section): boolean {
    return this.folded()[section] ?? true;
  }

  setOpen(section: Section, open: boolean): void {
    this.folded.update((held) => ({ ...held, [section]: open }));
  }

  unsaved(): boolean {
    const stored = this.stored();
    return stored !== null && !this.heldSaved() && changed(stored, this.name.value, this.draft());
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  load(): void {
    this.heldFailure.set(null);
    ask<Connection>(this.client, CLUSTER_GET, { id: this.id }).then(
      (cluster) => {
        if (!this.gone) {
          this.fill(cluster);
        }
      },
      (error: unknown) => this.heldFailure.set(callErrorOf(error)),
    );
  }

  loadTokenCommand(): void {
    const stored = this.stored();
    if (stored === null) {
      return;
    }
    this.tokenAsked = true;
    this.heldTokenFailure.set(null);
    const { access, namespaces, secrets, terminal } = stored;
    const grant = { access, namespaces, secrets, terminal };
    ask<Manifest>(this.client, CLUSTER_MANIFEST, grant).then(
      (answer) => this.heldTokenCommand.set(answer.tokenCommand),
      (error: unknown) => this.heldTokenFailure.set(callErrorOf(error)),
    );
  }

  async check(): Promise<void> {
    const stored = this.stored();
    if (stored === null || !this.checkable()) {
      return;
    }
    const sequence = ++this.checkSequence;
    this.heldRefusal.set(NO_REFUSAL);
    this.checkState.set({ phase: 'running' });
    try {
      const params = draftParams(stored, this.draft());
      const checked = await ask<Checked>(this.client, CLUSTER_EDIT_CHECK, params);
      if (sequence !== this.checkSequence) {
        return;
      }
      if (this.choice.value === 'file') {
        this.contexts.set(checked.contexts);
      }
      const { server, checks, found } = checked;
      this.checkState.set(
        checks.length > 0 ? { phase: 'done', server, checks, found } : { phase: 'idle' },
      );
    } catch (error: unknown) {
      if (sequence === this.checkSequence) {
        this.checkState.set({ phase: 'idle' });
        this.refuse(refusalOf(callErrorOf(error), shownPlaces(this.draft())));
      }
    }
  }

  async save(): Promise<void> {
    const stored = this.stored();
    if (stored === null || !this.savable()) {
      return;
    }
    this.heldSaving.set(true);
    this.heldRefusal.set(NO_REFUSAL);
    try {
      const params = { name: this.name.value, ...draftParams(stored, this.draft()) };
      this.idempotencyKey ??= newIdempotencyKey();
      const edited = await ask<Edited>(this.client, CLUSTER_EDIT, params, {
        idempotencyKey: this.idempotencyKey,
      });
      this.idempotencyKey = null;
      this.saved(edited);
    } catch (error: unknown) {
      const refusal = refusalOf(callErrorOf(error), shownPlaces(this.draft()));
      this.heldSaving.set(false);
      if (refusal.placed.context !== undefined && this.contexts() === null) {
        await this.check();
      }
      this.refuse(refusal);
    } finally {
      this.heldSaving.set(false);
    }
  }

  leave(): void {
    this.wipe();
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.screen({
        screen: CLUSTER_OVERVIEW,
        params: { cluster: this.id },
        agreed: true,
      });
      return;
    }
    this.navigation.leave();
  }

  pickFile(event: Event): Promise<void> {
    return this.files.pick(event);
  }

  private fill(cluster: Connection): void {
    this.name.setValue(cluster.name);
    this.server.setValue(cluster.server);
    this.access.setValue(cluster.access);
    this.scope.setValue(cluster.scope);
    this.namespaces.setValue(cluster.namespaces);
    this.secrets.setValue(cluster.secrets);
    this.terminal.setValue(cluster.terminal);
    const reads = storedReads(cluster);
    this.readNames.setValue(reads.namespaces);
    this.readMode.setValue(reads.mode);
    this.heldStored.set(cluster);
  }

  private followAuthority(authority: Keeping): void {
    if (authority === 'new' && this.choice.value === 'keep') {
      this.keyForced = true;
      this.choice.setValue('token');
    } else if (authority === 'keep' && this.keyForced) {
      this.keyForced = false;
      this.choice.setValue('keep');
    }
  }

  private saved(edited: Edited): void {
    this.heldSaved.set(true);
    this.wipe();
    const title = this.viewContext.descriptor?.ui?.title ?? EDIT_TITLE;
    this.toasts.success(this.t(DONE_KEY, { action: this.t(title) }));
    if (this.gone) {
      return;
    }
    const commands = edited.cleanupCommand.length > 0 || edited.manifest !== null;
    if (!commands) {
      this.leave();
      return;
    }
    this.manifest.setValue(edited.manifest ?? '');
    this.heldStored.set(edited);
    this.heldOutcome.set(edited);
  }

  private refuseFile(key: string): void {
    this.refuse({ placed: { kubeconfig: { path: 'kubeconfig', key } }, general: [] });
  }

  private refuse(refusal: Refusal<EditPlace>): void {
    if (this.gone) {
      return;
    }
    this.heldRefusal.set(refusal);
    this.folded.set({});
    const first = EDIT_PLACES.find((place) => refusal.placed[place] !== undefined);
    afterNextRender(() => revealRefusal(this.element.nativeElement, first), {
      injector: this.injector,
    });
  }

  private dropCheck(): void {
    this.checkSequence += 1;
    this.checkState.set({ phase: 'idle' });
    this.heldRefusal.set(NO_REFUSAL);
  }

  private wipe(): void {
    this.files.forget();
    this.answer.setValue('');
    this.kubeconfig.setValue('');
    this.certificate.setValue('');
    this.context.setValue('');
    this.contexts.set(null);
  }
}
