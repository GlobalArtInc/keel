import { Clipboard } from '@angular/cdk/clipboard';
import { DOCUMENT } from '@angular/common';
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
import { KeelI18n } from '@globalart/keel/client';
import { KeelFindingsComponent, newIdempotencyKey, saveFile } from '@globalart/keel/forms';
import {
  DONE_KEY,
  EMPTY_VALUE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxErrorComponent,
  PhxFieldErrorComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxPanelComponent,
  PhxPasswordComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
  PhxSwitcherComponent,
  PhxTagsFieldComponent,
  PhxTextButtonComponent,
  PhxToastService,
  type PhxSwitcherOption,
} from '@globalart/phoenix-ui';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { merge } from 'rxjs';
import { KubeChecksComponent } from './checks.component';
import { KubeCommandComponent } from './command.component';
import {
  CHOICE_ERROR,
  CLUSTER_CHECK,
  CLUSTER_CREATE,
  CLUSTER_MANIFEST,
  DOCUMENT_MAX,
  FILE_TOO_LARGE_ERROR,
  FILE_UNREADABLE_ERROR,
  KEYS,
  MANAGER_PREFIX,
  MANIFEST_DEBOUNCE_MS,
  MANIFEST_FILE,
  NAME_MAX,
  NO_REFUSAL,
  PLACES,
  RIGHT_REASON,
  ask,
  callErrorOf,
  checkLines,
  chosenContext,
  readText,
  refusalOf,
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

const EDITOR_HEIGHT = 320;

type Section = 'cluster' | 'may' | 'apply' | 'token' | 'check' | 'found';

function textControl(): FormControl<string> {
  return new FormControl('', { nonNullable: true });
}

function watched<T>(control: FormControl<T>): Signal<T> {
  return toSignal(control.valueChanges, { initialValue: control.value });
}

@Component({
  selector: 'keel-kube-cluster-connect',
  imports: [
    ReactiveFormsModule,
    KeelFindingsComponent,
    KubeChecksComponent,
    KubeCommandComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxCodeEditorComponent,
    PhxErrorComponent,
    PhxFieldErrorComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxPanelComponent,
    PhxPasswordComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
    PhxSwitcherComponent,
    PhxTagsFieldComponent,
    PhxTextButtonComponent,
  ],
  template: `
    <phx-form-sheet
      [title]="t(keys.title)"
      [closable]="true"
      [loading]="connecting()"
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
              <div>
                <phx-switcher [formControl]="access" [options]="rights()" />
              </div>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.namespaces)" data-field="namespaces">
            <div class="cell">
              <phx-tags-field
                [formControl]="namespaces"
                [error]="errors().namespaces ?? null"
                width="full"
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
        </phx-form-section>

        @if (way() === 'account') {
          <phx-form-section
            [title]="t(keys.apply)"
            [open]="isOpen('apply')"
            (openChange)="setOpen('apply', $event)"
          >
            <phx-form-row [label]="t(keys.file)" data-field="manifest">
              <div class="cell">
                <div class="stack">
                  @if (manifestMessage(); as message) {
                    <phx-error [text]="message" [retryLabel]="t(retry)" (retry)="loadManifest()" />
                  }
                  @defer (on immediate) {
                    <phx-code-editor
                      class="manifest"
                      readonly
                      language="yaml"
                      [label]="t(keys.file)"
                      [height]="height"
                      [formControl]="manifest"
                    />
                  }
                  <div class="buttons">
                    <button
                      phxButton
                      type="button"
                      icon="copy"
                      class="copy"
                      [disabled]="!manifestFresh()"
                      (click)="copy()"
                    >
                      {{ t(keys.copy) }}
                    </button>
                    <button
                      phxButton
                      type="button"
                      icon="download"
                      class="download"
                      [disabled]="!manifestFresh()"
                      (click)="download()"
                    >
                      {{ t(keys.download) }}
                    </button>
                  </div>
                </div>
                <p class="help">{{ t(keys.fileHint) }}</p>
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.command)">
              <div class="cell">
                <keel-kube-command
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
                <keel-kube-command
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
                <phx-password
                  class="answer"
                  [formControl]="answer"
                  required
                  autocomplete="off"
                  [error]="errors().answer ?? null"
                  (paste)="paste($event, answer)"
                  (drop)="drop($event, answer)"
                  width="full"
                />
                <p class="help">{{ t(keys.answerHint) }}</p>
              </div>
            </phx-form-row>
          </phx-form-section>
        } @else {
          <div class="file">
            <phx-form-row [label]="t(keys.kubeconfig)" required data-field="kubeconfig">
              <div class="cell">
                <div class="stack">
                  <phx-password
                    class="kubeconfig"
                    [formControl]="kubeconfig"
                    required
                    autocomplete="off"
                    [error]="errors().kubeconfig ?? null"
                    (paste)="paste($event, kubeconfig)"
                    (drop)="drop($event, kubeconfig)"
                    width="full"
                  />
                  <div class="buttons">
                    <input
                      #picker
                      class="picker"
                      type="file"
                      tabindex="-1"
                      aria-hidden="true"
                      (change)="pickFile($event)"
                    />
                    <button
                      phxButton
                      type="button"
                      icon="upload"
                      class="choose"
                      (click)="picker.click()"
                    >
                      {{ t(keys.chooseFile) }}
                    </button>
                  </div>
                </div>
                <p class="help">{{ t(keys.kubeconfigHint) }}</p>
              </div>
            </phx-form-row>
            @if (listed().length) {
              <phx-form-row [label]="t(keys.context)" data-field="context">
                <div class="cell">
                  <div class="stack">
                    <phx-radio-group [formControl]="context" [label]="t(keys.context)">
                      @for (row of listed(); track row.name; let index = $index) {
                        <div class="context" [attr.data-context]="row.name">
                          <phx-radio
                            [value]="row.name"
                            [label]="row.name"
                            [disabled]="row.reasons.length > 0"
                            [describedBy]="
                              row.reasons.length ? 'kube-context-reasons-' + index : null
                            "
                          />
                          @if (row.reasons.length) {
                            <ul class="reasons" [id]="'kube-context-reasons-' + index">
                              @for (reason of row.reasons; track reason) {
                                <li>{{ t(reason) }}</li>
                              }
                            </ul>
                          }
                        </div>
                      }
                    </phx-radio-group>
                    @if (errors().context; as error) {
                      <phx-field-error [text]="error" />
                    }
                  </div>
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
            <dt>{{ t(keys.workloads) }}</dt>
            <dd data-fact="workloads">{{ facts().workloads }}</dd>
            <dt>{{ t(keys.managed) }}</dt>
            <dd data-fact="managed">{{ facts().managed }}</dd>
          </dl>
        </phx-form-section>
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
            (click)="leave()"
          >
            {{ t(keys.cancel) }}
          </button>
        </div>
        @if (missingRight()) {
          <p class="help later">{{ t(keys.later) }}</p>
        }
      </phx-panel>
    </div>
  `,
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
    .sheet {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      container: kube-connect / inline-size;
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
    phx-form-section ::ng-deep .header {
      gap: 12px;
      height: auto;
      padding: 0;
      background-color: transparent;
      border-radius: var(--phx-radius-small);
    }
    phx-form-section ::ng-deep .header:hover,
    phx-form-section ::ng-deep .header:focus-visible {
      background-color: transparent;
    }
    phx-form-section ::ng-deep .title {
      font: var(--phx-heading-18);
    }
    phx-form-section ::ng-deep .chevron {
      order: -1;
    }
    .cell {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-self: stretch;
      width: 100%;
      min-width: 0;
    }
    .stack {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
    }
    .address {
      margin: 0;
      padding-top: calc((var(--phx-control-height) - 18px) / 2);
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .toggle {
      padding-block: calc((var(--phx-control-height) - 20px) / 2);
    }
    .help {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .picker {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      opacity: 0;
    }
    .reasons {
      margin: 4px 0 0;
      padding-left: 28px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      list-style: none;
    }
    .outcome {
      display: grid;
      flex: 0 0 auto;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      align-items: start;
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
    @container kube-connect (min-width: 880px) {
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
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeClusterConnectComponent {
  readonly keys = KEYS;
  readonly retry = RETRY_KEY;
  readonly choice = CHOICE_ERROR;
  readonly height = EDITOR_HEIGHT;
  readonly nameMax = NAME_MAX;

  readonly name = textControl();
  readonly server = textControl();
  readonly wayControl = new FormControl<Way>('account', { nonNullable: true });
  readonly access = new FormControl<Rights>('view', { nonNullable: true });
  readonly namespaces = new FormControl<string[]>([], { nonNullable: true });
  readonly secrets = new FormControl(false, { nonNullable: true });
  readonly answer = textControl();
  readonly kubeconfig = textControl();
  readonly context = textControl();
  readonly manifest = textControl();

  readonly way = watched(this.wayControl);

  private readonly viewContext = injectKeelViewContext();
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly navigation = inject(KeelNavigation);
  private readonly clipboard = inject(Clipboard);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly destroyRef = inject(DestroyRef);

  private readonly heldName = watched(this.name);
  private readonly heldAccess = watched(this.access);
  private readonly heldNamespaces = watched(this.namespaces);
  private readonly heldSecrets = watched(this.secrets);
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

  private manifestSequence = 0;
  private checkSequence = 0;
  private fileSequence = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private idempotencyKey: string | null = null;
  private gone = false;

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
  }));
  readonly running = computed(() => this.checkState().phase === 'running');
  readonly lines = computed(() => checkLines(this.grant(), this.checkState()));
  readonly listed = computed(() => {
    const rows = this.contexts() ?? [];
    return rows.length > 1 || rows.some((row) => row.reasons.length > 0) ? rows : [];
  });
  readonly fileAddress = computed(
    () => chosenContext(this.contexts() ?? [], this.heldContext())?.server ?? null,
  );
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
    return {
      nodes: found?.nodes ?? EMPTY_VALUE,
      workloads: total ?? EMPTY_VALUE,
      managed,
    };
  });
  readonly connectable = computed(() => {
    const byFile = this.way() === 'kubeconfig';
    const key = byFile ? this.heldKubeconfig() : this.heldAnswer();
    const waiting = byFile && this.contexts() === null && this.running();
    return this.heldName().trim() !== '' && key.trim() !== '' && !this.connecting() && !waiting;
  });
  readonly errors = computed<Partial<Record<Place, string>>>(() => {
    const placed = { ...this.manifestError().placed, ...this.refusal().placed };
    const texts: Partial<Record<Place, string>> = {};
    for (const place of PLACES) {
      const finding = placed[place];
      if (finding !== undefined) {
        texts[place] = this.t(finding.key ?? finding.code ?? '', finding.params);
      }
    }
    return texts;
  });
  readonly ways = computed<PhxSwitcherOption<Way>[]>(() => [
    { value: 'account', label: this.t(KEYS.wayAccount) },
    { value: 'kubeconfig', label: this.t(KEYS.wayFile) },
  ]);
  readonly rights = computed<PhxSwitcherOption<Rights>[]>(() => [
    { value: 'view', label: this.t(KEYS.rightsView) },
    { value: 'work', label: this.t(KEYS.rightsWork) },
    { value: 'full', label: this.t(KEYS.rightsFull) },
  ]);

  constructor() {
    merge(this.access.valueChanges, this.namespaces.valueChanges, this.secrets.valueChanges)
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
      .subscribe(() => this.dropCheck());
    this.kubeconfig.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
      this.fileSequence += 1;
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
      this.checkState.set(
        checked.checks.length > 0
          ? { phase: 'done', checks: checked.checks, found: checked.found }
          : { phase: 'idle' },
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
      if (this.wayControl.value === 'kubeconfig') {
        const server = await this.fileServer();
        if (server === null) {
          return;
        }
        params['server'] = server;
      }
      this.idempotencyKey ??= newIdempotencyKey();
      await ask(this.viewContext.client, CLUSTER_CREATE, params, {
        idempotencyKey: this.idempotencyKey,
      });
      this.idempotencyKey = null;
      this.connected();
    } catch (error: unknown) {
      this.refuse(refusalOf(callErrorOf(error), this.shownPlaces()));
    } finally {
      this.heldConnecting.set(false);
    }
  }

  leave(): void {
    this.wipe();
    this.navigation.leave();
  }

  paste(event: ClipboardEvent, control: FormControl<string>): void {
    this.take(event, event.clipboardData, control);
  }

  drop(event: DragEvent, control: FormControl<string>): void {
    this.take(event, event.dataTransfer, control);
  }

  async pickFile(event: Event): Promise<void> {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (file === undefined) {
      return;
    }
    if (file.size > DOCUMENT_MAX) {
      this.refuseFile(FILE_TOO_LARGE_ERROR);
      return;
    }
    const sequence = ++this.fileSequence;
    try {
      const text = await readText(file);
      if (!this.gone && sequence === this.fileSequence) {
        this.heldRefusal.set(NO_REFUSAL);
        this.kubeconfig.setValue(text);
      }
    } catch {
      this.refuseFile(FILE_UNREADABLE_ERROR);
    }
  }

  copy(): void {
    if (this.clipboard.copy(this.manifest.value)) {
      this.toasts.success(this.t(KEYS.copied));
    } else {
      this.toasts.danger(this.t(KEYS.copyFailed));
    }
  }

  download(): void {
    const blob = new Blob([this.manifest.value], { type: 'application/yaml' });
    saveFile({ blob, filename: MANIFEST_FILE }, this.document);
  }

  private take(event: Event, data: DataTransfer | null, control: FormControl<string>): void {
    const text = data?.getData('text/plain');
    if (!text) {
      return;
    }
    event.preventDefault();
    control.setValue(text);
  }

  private grantParams(): Grant {
    return {
      access: this.access.value,
      namespaces: this.namespaces.value,
      secrets: this.secrets.value,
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

  private async fileServer(): Promise<string | null> {
    const contexts = this.contexts() ?? (await this.check())?.contexts;
    if (contexts === undefined) {
      return null;
    }
    const row = chosenContext(contexts, this.context.value);
    if (row?.server) {
      return row.server;
    }
    this.refuse({
      placed: { context: { path: 'context', key: row?.reasons[0] ?? CHOICE_ERROR } },
      general: [],
    });
    return null;
  }

  private shownPlaces(): Place[] {
    const hidden: Place[] =
      this.wayControl.value === 'account' ? ['kubeconfig', 'context'] : ['server', 'answer'];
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
    afterNextRender(
      () => {
        const root = this.element.nativeElement;
        if (first === undefined) {
          root.querySelector('keel-findings')?.scrollIntoView({ block: 'nearest' });
          return;
        }
        root
          .querySelector(`[data-field="${first}"]`)
          ?.querySelector<HTMLElement>('input:not([type="file"]), textarea')
          ?.focus();
      },
      { injector: this.injector },
    );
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
    this.wipe();
    const title = this.viewContext.descriptor?.ui?.title ?? KEYS.title;
    this.toasts.success(this.t(DONE_KEY, { action: this.t(title) }));
    if (!this.gone) {
      this.navigation.leave();
    }
  }

  private wipe(): void {
    this.fileSequence += 1;
    this.answer.setValue('');
    this.kubeconfig.setValue('');
    this.context.setValue('');
    this.contexts.set(null);
  }
}
