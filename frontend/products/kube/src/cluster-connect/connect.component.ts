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
import { NgTemplateOutlet } from '@angular/common';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import { KeelFindingsComponent, newIdempotencyKey } from '@globalart/keel/forms';
import {
  DONE_KEY,
  EMPTY_VALUE,
  KeelNavigation,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxConfirmService,
  PhxFieldErrorComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxPanelComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
  PhxSwitcherComponent,
  PhxTextButtonComponent,
  PhxToastService,
  type PhxSwitcherOption,
  PhxCommandLineComponent,
} from '@globalart/phoenix-ui';
import { merge } from 'rxjs';
import { EDIT_KEYS } from '../cluster-edit/edit';
import {
  READS_KEYS,
  choicesOfFound,
  completeReads,
  readsOf,
  type FoundNamespace,
  type ReadMode,
} from '../shared/namespaces';
import { KubeNamespacesComponent } from '../shared/namespaces.component';
import { KubeReadsComponent } from '../shared/reads.component';
import { KubeChecksComponent } from './checks.component';
import { KubeContextsComponent } from './contexts.component';
import { KubeManifestComponent } from './manifest.component';
import { KubeSecretComponent } from './secret.component';
import {
  CHOICE_ERROR,
  CLUSTER_CHECK,
  CLUSTER_CREATE,
  CLUSTER_MANIFEST,
  KEYS,
  KubeFileIntake,
  MANAGER_PREFIX,
  MANIFEST_DEBOUNCE_MS,
  NAME_MAX,
  NO_REFUSAL,
  PLACES,
  RIGHT_REASON,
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
  type Grant,
  type Manifest,
  type Place,
  type Refusal,
  type Rights,
  type Way,
} from './connect';

type Section = 'cluster' | 'may' | 'apply' | 'token' | 'check' | 'found' | 'reads';

function textControl(): FormControl<string> {
  return new FormControl('', { nonNullable: true });
}

function watched<T>(control: FormControl<T>): Signal<T> {
  return toSignal(control.valueChanges, { initialValue: control.value });
}

@Component({
  selector: 'keel-kube-cluster-connect',
  imports: [
    NgTemplateOutlet,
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
    PhxFieldErrorComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxPanelComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
    PhxSwitcherComponent,
    PhxTextButtonComponent,
  ],
  template: `
    <phx-form-sheet
      #sheet
      [title]="t(keys.title)"
      [closable]="true"
      [loading]="connecting()"
      [canClose]="canClose"
      (closed)="leave()"
      (submitted)="connect()"
    >
      <div class="sheet">
        @if (refusal().general.length) {
          <keel-findings class="general" [findings]="refusal().general" />
        }

        <phx-form-section
          [title]="t(keys.cluster)"
          [open]="isOpen('cluster')"
          (openChange)="setOpen('cluster', $event)"
        >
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
            </div>
          </phx-form-row>
          @if (way() === 'account') {
            <phx-form-row [label]="t(keys.address)" required data-field="server">
              <div class="cell">
                <phx-input
                  [formControl]="server"
                  required
                  autocomplete="off"
                  [error]="errors().server ?? null"
                  width="full"
                />
                <p class="help">{{ t(keys.addressHint) }}</p>
              </div>
            </phx-form-row>
          }
          <phx-form-row [label]="t(keys.way)" data-field="way">
            <div class="cell">
              <div>
                <phx-switcher [formControl]="wayControl" [options]="ways()" />
              </div>
              <p class="help">{{ t(keys.wayHint) }}</p>
            </div>
          </phx-form-row>
        </phx-form-section>

        <phx-form-section
          [title]="t(keys.may)"
          [open]="isOpen('may')"
          (openChange)="setOpen('may', $event)"
        >
          <phx-form-row [label]="t(keys.rights)" data-field="access">
            <div class="cell">
              <phx-radio-group [formControl]="access" [label]="t(keys.rights)">
                <div class="choice" data-choice="view">
                  <phx-radio value="view" [label]="t(keys.rightsView)" />
                </div>
                <div class="choice" data-choice="work">
                  <phx-radio value="work" [label]="t(keys.rightsWork)" />
                </div>
                <div class="choice" data-choice="full">
                  <phx-radio value="full" [label]="t(keys.rightsFull)" />
                </div>
              </phx-radio-group>
              @if (grant().access === 'work') {
                <p class="help work">{{ t(keys.workHint) }}</p>
              }
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.namespaces)" data-field="namespaces">
            <div class="cell">
              <keel-kube-namespaces
                [formControl]="namespaces"
                [label]="t(keys.namespaces)"
                [choices]="choices()"
                [error]="errors().namespaces ?? null"
              />
              <p class="help">{{ t(keys.namespacesHint) }}</p>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.secrets)" data-field="secrets">
            <div class="cell">
              <div class="toggle">
                <phx-checkbox [formControl]="secrets" [label]="t(keys.secretsShow)" />
              </div>
              <p class="help">{{ t(keys.secretsHint) }}</p>
            </div>
          </phx-form-row>
          @if (grant().access !== 'view') {
            <phx-banner class="warning" status="warning">{{ t(keys.secretsWarning) }}</phx-banner>
          }
          <phx-form-row [label]="t(keys.terminal)" data-field="terminal">
            <div class="cell">
              <div class="toggle">
                <phx-checkbox [formControl]="terminal" [label]="t(keys.terminalShow)" />
              </div>
              <p class="help">{{ t(keys.terminalHint) }}</p>
            </div>
          </phx-form-row>
          @if (grant().terminal) {
            <phx-banner class="warning terminal" status="warning">
              {{ t(keys.terminalWarning) }}
            </phx-banner>
          }
        </phx-form-section>

        @if (way() === 'account') {
          <phx-form-section
            [title]="t(keys.apply)"
            [open]="isOpen('apply')"
            (openChange)="setOpen('apply', $event)"
          >
            <phx-form-row [label]="t(keys.file)" data-field="manifest">
              <div class="cell">
                <keel-kube-manifest
                  [control]="manifest"
                  [fresh]="manifestFresh()"
                  [message]="manifestMessage()"
                  (retried)="loadManifest()"
                />
                <p class="help">{{ t(keys.fileHint) }}</p>
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.command)">
              <div class="cell">
                <phx-command-line
                  wrap
                  class="apply-command"
                  [text]="commands()?.applyCommand ?? ''"
                  [label]="t(keys.command)"
                  [copyLabel]="t(keys.copyCommand)"
                />
              </div>
            </phx-form-row>
          </phx-form-section>

          <phx-form-section
            [title]="t(keys.token)"
            [open]="isOpen('token')"
            (openChange)="setOpen('token', $event)"
          >
            <phx-form-row [label]="t(keys.showToken)">
              <div class="cell">
                <phx-command-line
                  wrap
                  class="token-command"
                  [text]="commands()?.tokenCommand ?? ''"
                  [label]="t(keys.showToken)"
                  [copyLabel]="t(keys.copyCommand)"
                />
                <p class="help">{{ t(keys.showTokenHint) }}</p>
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.answer)" required data-field="answer">
              <div class="cell">
                <keel-kube-secret
                  kind="answer"
                  [control]="answer"
                  [error]="errors().answer ?? null"
                />
                <p class="help">{{ t(keys.answerHint) }}</p>
              </div>
            </phx-form-row>
          </phx-form-section>
        } @else {
          <div class="file">
            <phx-form-row [label]="t(keys.kubeconfig)" required data-field="kubeconfig">
              <div class="cell">
                <keel-kube-secret
                  kind="kubeconfig"
                  [control]="kubeconfig"
                  [error]="errors().kubeconfig ?? null"
                  [choose]="t(keys.chooseFile)"
                  (picked)="pickFile($event)"
                />
                <p class="help">{{ t(keys.kubeconfigHint) }}</p>
              </div>
            </phx-form-row>
            @if (listed().length) {
              <phx-form-row [label]="t(keys.context)" data-field="context">
                <div class="cell">
                  <keel-kube-contexts
                    [control]="context"
                    [rows]="listed()"
                    [label]="t(keys.context)"
                    [error]="errors().context ?? null"
                  />
                  @if (mustChoose()) {
                    <p class="help">{{ t(choice) }}</p>
                  }
                </div>
              </phx-form-row>
            } @else {
              @if (errors().context; as error) {
                <phx-field-error data-field="context" [text]="error" />
              }
            }
            @if (fileAddress(); as address) {
              <phx-form-row [label]="t(keys.address)" data-field="file-address">
                <div class="cell">
                  <p class="address">{{ address }}</p>
                  <p class="help">{{ t(keys.addressFromFile) }}</p>
                </div>
              </phx-form-row>
            }
          </div>
        }
      </div>
    </phx-form-sheet>

    <div class="outcome">
      <phx-panel class="check">
        <phx-form-section
          [title]="t(keys.check)"
          [open]="isOpen('check')"
          (openChange)="setOpen('check', $event)"
        >
          <keel-kube-checks [lines]="lines()" [busy]="running()" />
          <div>
            <button
              phxTextButton
              type="button"
              class="run"
              [disabled]="running() || connecting()"
              (click)="check()"
            >
              {{ t(asked() ? keys.checkAgain : keys.check) }}
            </button>
          </div>
        </phx-form-section>
      </phx-panel>

      <phx-panel class="found">
        <phx-form-section
          [title]="t(keys.found)"
          [open]="isOpen('found')"
          (openChange)="setOpen('found', $event)"
        >
          <dl class="facts">
            <dt>{{ t(keys.nodes) }}</dt>
            <dd data-fact="nodes">{{ facts().nodes }}</dd>
            @if (facts().namespaces; as listed) {
              <dt>{{ t(keys.foundNamespaces) }}</dt>
              <dd data-fact="namespaces">{{ listed }}</dd>
            }
            <dt>{{ t(keys.workloads) }}</dt>
            <dd data-fact="workloads">{{ facts().workloads }}</dd>
            <dt>{{ t(keys.managed) }}</dt>
            <dd data-fact="managed">{{ facts().managed }}</dd>
          </dl>
        </phx-form-section>
        @if (!readsShown()) {
          <ng-container *ngTemplateOutlet="actions" />
        }
      </phx-panel>
    </div>

    @if (readsShown()) {
      <phx-panel class="reads">
        <phx-form-section
          [title]="t(reading.title)"
          [open]="isOpen('reads')"
          (openChange)="setOpen('reads', $event)"
        >
          <div class="reading">
            <keel-kube-reads
              [modeControl]="readMode"
              [namesControl]="readNames"
              [mode]="readModeValue()"
              [chosen]="readNamesValue()"
              [choices]="choices()"
              [limit]="readLimit()"
              [reason]="listReason()"
              [error]="errors().reads ?? null"
            />
          </div>
        </phx-form-section>
        <ng-container *ngTemplateOutlet="actions" />
      </phx-panel>
    }

    <ng-template #actions>
      <div class="buttons actions">
        <button
          phxButton="primary"
          type="button"
          class="connect"
          [loading]="connecting()"
          [disabled]="!connectable()"
          (click)="connect()"
        >
          {{ t(keys.connect) }}
        </button>
        <button
          phxButton
          type="button"
          class="cancel"
          [disabled]="connecting()"
          (click)="sheet.requestClose()"
        >
          {{ t(keys.cancel) }}
        </button>
      </div>
      @if (missingRight()) {
        <p class="help later">{{ t(keys.later) }}</p>
      }
    </ng-template>
  `,
  styleUrls: ['../shared/form.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-height: 0;
      overflow-y: auto;
    }
    phx-form-sheet {
      flex: 0 0 auto;
      max-height: none;
    }
    .sheet phx-form-section,
    .file {
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
    }
    .file {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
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
    .outcome {
      display: grid;
      flex: 0 0 auto;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      align-items: start;
    }
    .reads {
      flex: 0 0 auto;
    }
    .reading {
      container: kube-form / inline-size;
    }
    .run {
      color: var(--phx-accent-text);
    }
    .facts {
      display: grid;
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
      margin: 0;
      font: var(--phx-text-14);
    }
    .facts dt,
    .facts dd {
      margin: 0;
      padding: 10px 12px 10px 0;
      border-bottom: 1px solid var(--phx-line);
      overflow-wrap: anywhere;
    }
    .facts dt {
      color: var(--phx-ink-muted);
    }
    .actions {
      margin-top: 16px;
    }
    .later {
      margin-top: 12px;
    }
    @media (max-width: 960px) {
      .outcome {
        grid-template-columns: minmax(0, 1fr);
      }
    }
    @media (max-width: 640px) {
      phx-switcher {
        width: 100%;
      }
    }
  `,
  host: {
    'data-view': 'kube.cluster.create',
    '(window:beforeunload)': 'holdUnload($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeClusterConnectComponent {
  readonly keys = KEYS;
  readonly choice = CHOICE_ERROR;
  readonly nameMax = NAME_MAX;

  readonly name = textControl();
  readonly server = textControl();
  readonly wayControl = new FormControl<Way>('account', { nonNullable: true });
  readonly access = new FormControl<Rights>('view', { nonNullable: true });
  readonly namespaces = new FormControl<string[]>([], { nonNullable: true });
  readonly secrets = new FormControl(false, { nonNullable: true });
  readonly terminal = new FormControl(false, { nonNullable: true });
  readonly answer = textControl();
  readonly kubeconfig = textControl();
  readonly context = textControl();
  readonly manifest = textControl();
  readonly readMode = new FormControl<ReadMode>('all', { nonNullable: true });
  readonly readNames = new FormControl<string[]>([], { nonNullable: true });
  readonly reading = READS_KEYS;

  readonly way = watched(this.wayControl);
  readonly readModeValue = watched(this.readMode);
  readonly readNamesValue = watched(this.readNames);

  private readonly viewContext = injectKeelViewContext();
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly navigation = inject(KeelNavigation);
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly destroyRef = inject(DestroyRef);

  private readonly heldName = watched(this.name);
  private readonly heldAccess = watched(this.access);
  private readonly heldNamespaces = watched(this.namespaces);
  private readonly heldSecrets = watched(this.secrets);
  private readonly heldTerminal = watched(this.terminal);
  private readonly heldAnswer = watched(this.answer);
  private readonly heldKubeconfig = watched(this.kubeconfig);
  private readonly heldContext = watched(this.context);

  private readonly heldCommands = signal<Manifest | null>(null);
  private readonly heldFresh = signal(false);
  private readonly manifestError = signal<Refusal>(NO_REFUSAL);
  private readonly manifestFailure = signal<string | null>(null);
  private readonly heldRefusal = signal<Refusal>(NO_REFUSAL);
  private readonly contexts = signal<ContextRow[] | null>(null);
  private readonly checkState = signal<CheckState>({ phase: 'idle' });
  private readonly heldAsked = signal(false);
  private readonly heldConnecting = signal(false);
  private readonly folded = signal<Partial<Record<Section, boolean>>>({});
  private readonly known = signal<FoundNamespace[] | null>(null);

  private readonly files = new KubeFileIntake(
    (text) => {
      this.heldRefusal.set(NO_REFUSAL);
      this.kubeconfig.setValue(text);
    },
    (key) => this.refuseFile(key),
  );

  private manifestSequence = 0;
  private checkSequence = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private idempotencyKey: string | null = null;
  private gone = false;
  private done = false;

  readonly commands = this.heldCommands.asReadonly();
  readonly manifestFresh = this.heldFresh.asReadonly();
  readonly manifestMessage = this.manifestFailure.asReadonly();
  readonly refusal = this.heldRefusal.asReadonly();
  readonly asked = this.heldAsked.asReadonly();
  readonly connecting = this.heldConnecting.asReadonly();

  readonly grant = computed<Grant>(() => ({
    access: this.heldAccess(),
    namespaces: this.heldNamespaces(),
    secrets: this.heldSecrets(),
    terminal: this.heldTerminal(),
  }));
  readonly choices = computed(() => {
    const known = this.known();
    return known === null
      ? null
      : choicesOfFound(known, (count) => this.t(READS_KEYS.pods, { count }));
  });
  readonly readLimit = computed(() => {
    const namespaces = this.heldNamespaces();
    return this.heldAccess() === 'view' && namespaces.length > 0 ? namespaces : null;
  });
  readonly readsShown = computed(() => {
    const state = this.checkState();
    return (
      (state.phase === 'done' && state.found !== null) ||
      this.known() !== null ||
      this.readModeValue() !== 'all'
    );
  });
  readonly listReason = computed(() => {
    const state = this.checkState();
    return this.known() === null && state.phase === 'done' && state.found !== null
      ? this.t(READS_KEYS.unread)
      : null;
  });
  readonly running = computed(() => this.checkState().phase === 'running');
  readonly lines = computed(() => checkLines(this.grant(), this.checkState()));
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
  readonly missingRight = computed(() => {
    const state = this.checkState();
    return (
      state.phase === 'done' &&
      state.checks.some((row) => row.result === 'no' && row.reason === RIGHT_REASON)
    );
  });
  readonly facts = computed(() => {
    const state = this.checkState();
    const found = state.phase === 'done' ? state.found : null;
    const total = found?.workloads ?? null;
    const managers = found?.managers ?? null;
    let managed = EMPTY_VALUE;
    if (managers !== null) {
      managed =
        managers.length === 0
          ? this.t(KEYS.managedNone)
          : managers
              .map((entry) =>
                this.t(KEYS.managedBy, {
                  manager: this.t(MANAGER_PREFIX + entry.manager),
                  managed: entry.workloads,
                  total,
                }),
              )
              .join('; ');
    }
    const listed = found?.namespaces ?? null;
    let namespaces: string | null = null;
    if (listed !== null) {
      const system = listed.filter((entry) => entry.system).length;
      namespaces =
        system === 0
          ? String(listed.length)
          : this.t(KEYS.foundSystem, { total: listed.length, system });
    }
    return {
      namespaces,
      nodes: found?.nodes ?? EMPTY_VALUE,
      workloads: total ?? EMPTY_VALUE,
      managed,
    };
  });
  readonly connectable = computed(() => {
    const key = this.way() === 'kubeconfig' ? this.heldKubeconfig() : this.heldAnswer();
    const reads = readsOf(this.readModeValue(), this.readNamesValue());
    return (
      this.heldName().trim() !== '' &&
      key.trim() !== '' &&
      completeReads(reads) &&
      !this.connecting()
    );
  });
  readonly errors = computed<Partial<Record<Place, string>>>(() => {
    const placed = { ...this.manifestError().placed, ...this.refusal().placed };
    return placedTexts(placed, PLACES, (key, params) => this.t(key, params));
  });
  readonly ways = computed<PhxSwitcherOption<Way>[]>(() => [
    { value: 'account', label: this.t(KEYS.wayAccount) },
    { value: 'kubeconfig', label: this.t(KEYS.wayFile) },
  ]);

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
      this.access.valueChanges,
      this.namespaces.valueChanges,
      this.secrets.valueChanges,
      this.terminal.valueChanges,
    )
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        this.dropCheck();
        this.scheduleManifest();
      });
    merge(
      this.server.valueChanges,
      this.wayControl.valueChanges,
      this.answer.valueChanges,
      this.context.valueChanges,
    )
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        this.known.set(null);
        this.dropCheck();
      });
    merge(this.readMode.valueChanges, this.readNames.valueChanges)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.heldRefusal.set(NO_REFUSAL));
    this.kubeconfig.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
      this.known.set(null);
      this.files.forget();
      this.contexts.set(null);
      this.context.setValue('');
      this.dropCheck();
    });
    this.name.valueChanges
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.heldRefusal.set(NO_REFUSAL));
    this.destroyRef.onDestroy(() => {
      this.gone = true;
      clearTimeout(this.timer);
      this.manifestSequence += 1;
      this.wipe();
    });
    this.loadManifest();
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  isOpen(section: Section): boolean {
    return this.folded()[section] ?? true;
  }

  setOpen(section: Section, open: boolean): void {
    this.folded.update((held) => ({ ...held, [section]: open }));
  }

  unsaved(): boolean {
    const typed = [
      this.name.value,
      this.server.value,
      this.answer.value,
      this.kubeconfig.value,
    ].some((value) => value.trim() !== '');
    const chosen =
      this.access.value !== 'view' ||
      this.namespaces.value.length > 0 ||
      this.secrets.value ||
      this.terminal.value ||
      this.readMode.value !== 'all';
    return !this.done && (typed || chosen);
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  loadManifest(): void {
    clearTimeout(this.timer);
    const sequence = ++this.manifestSequence;
    this.heldFresh.set(false);
    this.manifestFailure.set(null);
    this.manifestError.set(NO_REFUSAL);
    ask<Manifest>(this.viewContext.client, CLUSTER_MANIFEST, this.grantParams()).then(
      (answer) => {
        if (sequence !== this.manifestSequence) {
          return;
        }
        this.manifest.setValue(answer.manifest);
        this.heldCommands.set(answer);
        this.heldFresh.set(true);
      },
      (error: unknown) => {
        if (sequence !== this.manifestSequence) {
          return;
        }
        const failure = callErrorOf(error);
        const refusal = refusalOf(failure, ['namespaces']);
        this.manifest.setValue('');
        this.manifestError.set(refusal);
        this.manifestFailure.set(
          refusal.general.length > 0 ? describeError(this.i18n, failure) : null,
        );
      },
    );
  }

  async check(): Promise<Checked | null> {
    if (this.running()) {
      return null;
    }
    const sequence = ++this.checkSequence;
    this.heldAsked.set(true);
    this.heldRefusal.set(NO_REFUSAL);
    this.checkState.set({ phase: 'running' });
    try {
      const checked = await ask<Checked>(this.viewContext.client, CLUSTER_CHECK, this.keyParams());
      if (sequence !== this.checkSequence) {
        return null;
      }
      if (this.wayControl.value === 'kubeconfig') {
        this.contexts.set(checked.contexts);
      }
      const { server, checks, found } = checked;
      if (found?.namespaces) {
        this.known.set(found.namespaces);
      }
      this.checkState.set(
        checks.length > 0 ? { phase: 'done', server, checks, found } : { phase: 'idle' },
      );
      return checked;
    } catch (error: unknown) {
      if (sequence === this.checkSequence) {
        this.checkState.set({ phase: 'idle' });
        this.refuse(refusalOf(callErrorOf(error), this.shownPlaces()));
      }
      return null;
    }
  }

  async connect(): Promise<void> {
    if (!this.connectable()) {
      return;
    }
    this.heldConnecting.set(true);
    this.heldRefusal.set(NO_REFUSAL);
    try {
      const params: Record<string, unknown> = { name: this.name.value, ...this.keyParams() };
      if (this.readMode.value !== 'all') {
        params['reads'] = readsOf(this.readMode.value, this.readNames.value);
      }
      this.idempotencyKey ??= newIdempotencyKey();
      await ask(this.viewContext.client, CLUSTER_CREATE, params, {
        idempotencyKey: this.idempotencyKey,
      });
      this.idempotencyKey = null;
      this.connected();
    } catch (error: unknown) {
      const refusal = refusalOf(callErrorOf(error), this.shownPlaces());
      if (refusal.placed.context !== undefined && this.contexts() === null) {
        await this.check();
      }
      this.refuse(refusal);
    } finally {
      this.heldConnecting.set(false);
    }
  }

  leave(): void {
    this.wipe();
    this.navigation.leave();
  }

  pickFile(event: Event): Promise<void> {
    return this.files.pick(event);
  }

  private grantParams(): Grant {
    return {
      access: this.access.value,
      namespaces: this.namespaces.value,
      secrets: this.secrets.value,
      terminal: this.terminal.value,
    };
  }

  private keyParams(): Record<string, unknown> {
    const params: Record<string, unknown> = { ...this.grantParams(), way: this.wayControl.value };
    if (this.wayControl.value === 'account') {
      params['answer'] = this.answer.value;
      const server = this.server.value.trim();
      if (server !== '') {
        params['server'] = server;
      }
    } else {
      params['kubeconfig'] = this.kubeconfig.value;
      if (this.context.value !== '') {
        params['context'] = this.context.value;
      }
    }
    return params;
  }

  private shownPlaces(): Place[] {
    const hidden: Place[] =
      this.wayControl.value === 'account' ? ['kubeconfig', 'context'] : ['server', 'answer'];
    if (this.readMode.value === 'all') {
      hidden.push('reads');
    }
    return PLACES.filter((place) => !hidden.includes(place));
  }

  private refuseFile(key: string): void {
    this.refuse({ placed: { kubeconfig: { path: 'kubeconfig', key } }, general: [] });
  }

  private refuse(refusal: Refusal): void {
    if (this.gone) {
      return;
    }
    this.heldRefusal.set(refusal);
    this.folded.set({});
    const first = PLACES.find((place) => refusal.placed[place] !== undefined);
    afterNextRender(() => revealRefusal(this.element.nativeElement, first), {
      injector: this.injector,
    });
  }

  private dropCheck(): void {
    this.checkSequence += 1;
    this.checkState.set({ phase: 'idle' });
    this.heldRefusal.set(NO_REFUSAL);
  }

  private scheduleManifest(): void {
    clearTimeout(this.timer);
    this.manifestSequence += 1;
    this.heldFresh.set(false);
    this.manifestFailure.set(null);
    this.manifestError.set(NO_REFUSAL);
    this.timer = setTimeout(() => this.loadManifest(), MANIFEST_DEBOUNCE_MS);
  }

  private connected(): void {
    this.done = true;
    this.wipe();
    const title = this.viewContext.descriptor?.ui?.title ?? KEYS.title;
    this.toasts.success(this.t(DONE_KEY, { action: this.t(title) }));
    if (!this.gone) {
      this.navigation.leave();
    }
  }

  private wipe(): void {
    this.files.forget();
    this.answer.setValue('');
    this.kubeconfig.setValue('');
    this.context.setValue('');
    this.contexts.set(null);
  }
}
