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
  type WritableSignal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule, type AbstractControl } from '@angular/forms';
import { KeelClient, KeelI18n, isTaskRef } from '@globalart/keel/client';
import { KeelFindingsComponent, newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError, FieldError } from '@globalart/keel/meta';
import {
  DONE_KEY,
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelTasks,
  describeError,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxConfirmService,
  PhxFieldErrorComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxIconButtonComponent,
  PhxInputComponent,
  PhxNumberFieldComponent,
  PhxPasswordComponent,
  PhxSelectComponent,
  PhxToastService,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import {
  CONTAINER_CREATE,
  CONTAINER_LIST,
  KEYS,
  NETWORKS_PAGE,
  NETWORK_OPTIONS,
  ROWS_MAX,
  TARGET_ERROR,
  TOO_MANY_ERROR,
  VOLUMES_PAGE,
  VOLUME_LIST,
  answerOf,
  pastedPairs,
  rowPathOf,
  type Listing,
  type Mount,
  type NewContainer,
  type Pair,
  type PairList,
  type Restart,
  type RowList,
  type Section,
} from './create';

export interface PairRow {
  id: number;
  name: FormControl<string>;
  value: FormControl<string>;
}

export interface VolumeRow {
  id: number;
  name: FormControl<string | null>;
  target: FormControl<string>;
  readOnly: FormControl<boolean>;
  options: Signal<PhxSelectOption<string>[]>;
}

interface Choice {
  value: string;
  label: string;
}

type Spot = AbstractControl | RowList;

interface Refused {
  finding: FieldError;
  section: Section;
}

interface Placed {
  spot: Spot;
  section: Section;
}

interface Sent {
  variables: PairRow[];
  secrets: PairRow[];
  volumes: VolumeRow[];
}

const FOCUSABLE = 'input, textarea, [role="combobox"], button';

function textControl(): FormControl<string> {
  return new FormControl('', { nonNullable: true });
}

function numberControl(): FormControl<number | null> {
  return new FormControl<number | null>(null);
}

function filledPair(row: PairRow): boolean {
  return row.name.value.trim() !== '' || row.value.value !== '';
}

function filledVolume(row: VolumeRow): boolean {
  return (
    (row.name.value ?? '').trim() !== '' || row.target.value.trim() !== '' || row.readOnly.value
  );
}

function pairOf(row: PairRow): Pair {
  return { name: row.name.value.trim(), value: row.value.value };
}

function mountOf(row: VolumeRow): Mount {
  return {
    name: (row.name.value ?? '').trim(),
    target: row.target.value.trim(),
    readOnly: row.readOnly.value,
  };
}

@Component({
  selector: 'keel-containers-create',
  imports: [
    ReactiveFormsModule,
    KeelFindingsComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxFieldErrorComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxIconButtonComponent,
    PhxInputComponent,
    PhxNumberFieldComponent,
    PhxPasswordComponent,
    PhxSelectComponent,
  ],
  template: `
    <phx-form-sheet
      #sheet
      [title]="t(keys.title)"
      [closable]="true"
      [loading]="pending()"
      [canClose]="canClose"
      (closed)="leave()"
      (submitted)="create()"
    >
      <div class="sheet">
        @if (general().length) {
          <keel-findings class="general" [findings]="general()" />
        }

        <phx-form-section
          [title]="t(keys.pageContainer)"
          [open]="isOpen('container')"
          (openChange)="setOpen('container', $event)"
        >
          <phx-form-row [label]="t(keys.image)" required data-field="image">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(image)">
                <phx-input
                  [formControl]="image"
                  required
                  autocomplete="off"
                  [error]="errorOf(image)"
                  width="full"
                />
              </div>
              <p class="help">{{ t(keys.imageHint) }}</p>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.name)" required data-field="name">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(name)">
                <phx-input
                  [formControl]="name"
                  required
                  autocomplete="off"
                  [error]="errorOf(name)"
                  width="full"
                />
              </div>
              <p class="help">{{ t(keys.nameHint) }}</p>
            </div>
          </phx-form-row>
        </phx-form-section>

        <phx-form-section
          [title]="t(keys.pageAccess)"
          [open]="isOpen('access')"
          (openChange)="setOpen('access', $event)"
        >
          <phx-form-row [label]="t(keys.port)" data-field="port">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(port)">
                <phx-number-field
                  [formControl]="port"
                  [min]="1"
                  [max]="65535"
                  [error]="errorOf(port)"
                  width="full"
                />
              </div>
              <p class="help">{{ t(keys.portHint) }}. {{ t(keys.portLocal) }}</p>
            </div>
          </phx-form-row>
          @if (hasPort()) {
            <phx-form-row [label]="t(keys.serverPort)" data-field="serverPort">
              <div class="cell">
                <div class="field" [attr.data-invalid]="invalid(serverPort)">
                  <phx-number-field
                    [formControl]="serverPort"
                    [min]="1024"
                    [max]="65535"
                    [error]="errorOf(serverPort)"
                    width="full"
                  />
                </div>
                <p class="help">{{ t(keys.serverPortHint) }}</p>
              </div>
            </phx-form-row>
          }
          <phx-form-row [label]="t(keys.network)" data-field="network">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(network)">
                <phx-select
                  [formControl]="network"
                  [options]="networkOptions()"
                  [loading]="networks().phase === 'loading'"
                  [error]="errorOf(network)"
                  width="full"
                />
              </div>
              <div class="help">
                <p>{{ t(keys.networkHint) }}</p>
                @if (networksFailure(); as reason) {
                  <p class="unlisted">{{ t(keys.networksUnlisted, { reason }) }}</p>
                }
              </div>
            </div>
          </phx-form-row>
        </phx-form-section>

        <phx-form-section
          [title]="t(keys.pageSettings)"
          [open]="isOpen('settings')"
          (openChange)="setOpen('settings', $event)"
        >
          <phx-form-row [label]="t(keys.variables)" data-field="variables">
            <div class="cell">
              <div class="rows">
                @for (row of variables(); track row.id) {
                  <div class="row" [attr.data-row]="row.id">
                    <div
                      class="field key"
                      [attr.data-invalid]="invalid(row.name)"
                      (paste)="paste($event, 'variables', row)"
                    >
                      <phx-input
                        class="mono"
                        [formControl]="row.name"
                        [placeholder]="t(keys.variableName)"
                        autocomplete="off"
                        [error]="errorOf(row.name)"
                        width="full"
                      />
                    </div>
                    <div class="field held" [attr.data-invalid]="invalid(row.value)">
                      <phx-input
                        [formControl]="row.value"
                        [placeholder]="t(keys.variableValue)"
                        autocomplete="off"
                        [error]="errorOf(row.value)"
                        width="full"
                      />
                    </div>
                    <button
                      phxIconButton="transparent"
                      type="button"
                      class="remove"
                      icon="x"
                      [label]="t(keys.removeRow)"
                      (click)="removePair('variables', row)"
                    ></button>
                  </div>
                }
                <div class="list-end" [attr.data-invalid]="invalid('variables')">
                  <button
                    phxButton
                    type="button"
                    icon="plus"
                    class="add-variable"
                    [disabled]="pairsFull()"
                    (click)="addPair('variables')"
                  >
                    {{ t(keys.addVariable) }}
                  </button>
                  @if (errorOf('variables'); as error) {
                    <phx-field-error [text]="error" />
                  }
                </div>
              </div>
              <p class="help">{{ t(keys.variablesHint) }}</p>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.secrets)" data-field="secrets">
            <div class="cell">
              <div class="rows">
                @for (row of secrets(); track row.id) {
                  <div class="row" [attr.data-row]="row.id">
                    <div
                      class="field key"
                      [attr.data-invalid]="invalid(row.name)"
                      (paste)="paste($event, 'secrets', row)"
                    >
                      <phx-input
                        class="mono"
                        [formControl]="row.name"
                        [placeholder]="t(keys.secretName)"
                        autocomplete="off"
                        [error]="errorOf(row.name)"
                        width="full"
                      />
                    </div>
                    <div class="field held" [attr.data-invalid]="invalid(row.value)">
                      <phx-password
                        [formControl]="row.value"
                        [placeholder]="t(keys.secretValue)"
                        autocomplete="new-password"
                        [error]="errorOf(row.value)"
                        width="full"
                      />
                    </div>
                    <button
                      phxIconButton="transparent"
                      type="button"
                      class="remove"
                      icon="x"
                      [label]="t(keys.removeRow)"
                      (click)="removePair('secrets', row)"
                    ></button>
                  </div>
                }
                <div class="list-end" [attr.data-invalid]="invalid('secrets')">
                  <button
                    phxButton
                    type="button"
                    icon="plus"
                    class="add-secret"
                    [disabled]="pairsFull()"
                    (click)="addPair('secrets')"
                  >
                    {{ t(keys.addSecret) }}
                  </button>
                  @if (errorOf('secrets'); as error) {
                    <phx-field-error [text]="error" />
                  }
                </div>
              </div>
              <p class="help">{{ t(keys.secretsHint) }}</p>
            </div>
          </phx-form-row>
        </phx-form-section>

        <phx-form-section
          [title]="t(keys.pageFiles)"
          [open]="isOpen('files')"
          (openChange)="setOpen('files', $event)"
        >
          <phx-form-row [label]="t(keys.volumes)" data-field="volumes">
            <div class="cell">
              <div class="rows">
                @for (row of volumes(); track row.id) {
                  <div class="row" [attr.data-row]="row.id">
                    <div class="field key" [attr.data-invalid]="invalid(row.name)">
                      @if (volumesFailure() === null) {
                        <phx-select
                          [formControl]="row.name"
                          [options]="row.options()"
                          [placeholder]="t(keys.volumeChoose)"
                          [loading]="volumeNames().phase === 'loading'"
                          searchable
                          (searchChange)="typed.set($event)"
                          (closed)="typed.set('')"
                          [error]="errorOf(row.name)"
                          width="full"
                        />
                      } @else {
                        <phx-input
                          [formControl]="row.name"
                          [placeholder]="t(keys.volumeName)"
                          autocomplete="off"
                          [error]="errorOf(row.name)"
                          width="full"
                        />
                      }
                    </div>
                    <div class="field held" [attr.data-invalid]="invalid(row.target)">
                      <phx-input
                        class="mono"
                        [formControl]="row.target"
                        [placeholder]="t(keys.volumeTarget)"
                        autocomplete="off"
                        [error]="errorOf(row.target)"
                        width="full"
                      />
                    </div>
                    <button
                      phxIconButton="transparent"
                      type="button"
                      class="remove"
                      icon="x"
                      [label]="t(keys.removeRow)"
                      (click)="removeVolume(row)"
                    ></button>
                    <div class="only">
                      <phx-checkbox [formControl]="row.readOnly" [label]="t(keys.readOnly)" />
                    </div>
                  </div>
                }
                <div class="list-end" [attr.data-invalid]="invalid('volumes')">
                  <button
                    phxButton
                    type="button"
                    icon="plus"
                    class="add-volume"
                    [disabled]="volumesFull()"
                    (click)="addVolume()"
                  >
                    {{ t(keys.addVolume) }}
                  </button>
                  @if (errorOf('volumes'); as error) {
                    <phx-field-error [text]="error" />
                  }
                </div>
              </div>
              <div class="help">
                <p>{{ t(keys.volumesHint) }}</p>
                @if (volumesFailure(); as reason) {
                  <p class="unlisted">{{ t(keys.volumesUnlisted, { reason }) }}</p>
                }
              </div>
            </div>
          </phx-form-row>
        </phx-form-section>

        <phx-form-section
          [title]="t(keys.pageLimits)"
          [open]="isOpen('limits')"
          (openChange)="setOpen('limits', $event)"
        >
          <phx-form-row [label]="t(keys.memory)" data-field="memory">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(memory)">
                <phx-number-field
                  [formControl]="memory"
                  [min]="0"
                  [step]="64"
                  [unit]="t(keys.mib)"
                  [error]="errorOf(memory)"
                  width="full"
                />
              </div>
              <p class="help">{{ t(keys.memoryHint) }}</p>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.cpu)" data-field="cpu">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(cpu)">
                <phx-number-field
                  [formControl]="cpu"
                  [min]="0"
                  [step]="0.5"
                  [unit]="t(keys.cores)"
                  [error]="errorOf(cpu)"
                  width="full"
                />
              </div>
              <p class="help">{{ t(keys.cpuHint) }}</p>
            </div>
          </phx-form-row>
          <phx-form-row [label]="t(keys.restart)" data-field="restart">
            <div class="cell">
              <div class="field" [attr.data-invalid]="invalid(restart)">
                <phx-select
                  [formControl]="restart"
                  [options]="restarts()"
                  [error]="errorOf(restart)"
                  width="full"
                />
              </div>
            </div>
          </phx-form-row>
        </phx-form-section>

        @if (appears(); as list) {
          <phx-banner class="appears" status="info">
            <strong>{{ t(keys.appears) }}</strong> {{ list }}.
          </phx-banner>
        }
      </div>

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
      container: containers-create / inline-size;
    }
    phx-form-section {
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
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
    .rows {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
    }
    .row {
      display: grid;
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr) auto;
      gap: 8px;
      align-items: start;
    }
    .only {
      grid-column: 1 / -1;
    }
    .list-end {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: flex-start;
    }
    .mono ::ng-deep input {
      font: var(--phx-mono-14);
    }
    .help {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .help p {
      margin: 0;
    }
    @container containers-create (min-width: 880px) {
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
    @container containers-create (max-width: 480px) {
      .row {
        grid-template-columns: minmax(0, 1fr) auto;
      }
      .key,
      .held {
        grid-column: 1;
      }
      .remove {
        grid-column: 2;
        grid-row: 1;
      }
    }
  `,
  host: {
    'data-view': 'containers.container.create',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersCreateComponent {
  readonly keys = KEYS;

  readonly image = textControl();
  readonly name = textControl();
  readonly network = textControl();
  readonly port = numberControl();
  readonly serverPort = numberControl();
  readonly memory = numberControl();
  readonly cpu = numberControl();
  readonly restart = new FormControl<Restart>('always', { nonNullable: true });
  readonly typed = signal('');

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly tasks = inject(KeelTasks);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly injector = inject(Injector);
  private readonly destroyRef = inject(DestroyRef);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);

  private readonly revision = signal(0);
  private readonly refused = signal<ReadonlyMap<Spot, Refused>>(new Map());
  private readonly heldGeneral = signal<FieldError[]>([]);
  private readonly heldPending = signal(false);
  private readonly folded = signal<Partial<Record<Section, boolean>>>({});
  private readonly heldVolumeNames = signal<Listing<string>>({ phase: 'loading' });
  private readonly heldNetworks = signal<Listing<Choice>>({ phase: 'loading' });
  private readonly heldVariables = signal<PairRow[]>([]);
  private readonly heldSecrets = signal<PairRow[]>([]);
  private readonly heldVolumes = signal<VolumeRow[]>([]);

  private lastRow = 0;
  private idempotencyKey: string | null = null;
  private gone = false;

  readonly variables = this.heldVariables.asReadonly();
  readonly secrets = this.heldSecrets.asReadonly();
  readonly volumes = this.heldVolumes.asReadonly();
  readonly volumeNames = this.heldVolumeNames.asReadonly();
  readonly networks = this.heldNetworks.asReadonly();
  readonly general = this.heldGeneral.asReadonly();
  readonly pending = this.heldPending.asReadonly();

  readonly pairsFull = computed(() => this.variables().length + this.secrets().length >= ROWS_MAX);
  readonly volumesFull = computed(() => this.volumes().length >= ROWS_MAX);
  readonly volumesFailure = computed(() => {
    const listing = this.volumeNames();
    return listing.phase === 'failed' ? listing.reason : null;
  });
  readonly networksFailure = computed(() => {
    const listing = this.networks();
    return listing.phase === 'failed' ? listing.reason : null;
  });
  readonly hasPort = computed(() => {
    this.revision();
    return this.port.value !== null;
  });
  readonly ready = computed(() => {
    this.revision();
    return this.image.value.trim() !== '' && this.name.value.trim() !== '' && !this.pending();
  });
  readonly networkOptions = computed<PhxSelectOption<string>[]>(() => {
    const listing = this.networks();
    const rows = listing.phase === 'ready' ? listing.rows : [];
    return [{ value: '', label: this.t(KEYS.networkOwn) }, ...rows];
  });
  readonly restarts = computed<PhxSelectOption<Restart>[]>(() => [
    { value: 'always', label: this.t(KEYS.restartAlways) },
    { value: 'on-failure', label: this.t(KEYS.restartOnFailure) },
    { value: 'no', label: this.t(KEYS.restartNo) },
  ]);
  readonly appears = computed(() => {
    this.revision();
    const name = this.name.value.trim();
    if (name === '') {
      return null;
    }
    const items = [this.t(KEYS.itemContainer, { name })];
    const volumes = this.volumeNames();
    const mounted = this.volumes().map((row) => (row.name.value ?? '').trim());
    for (const volume of new Set(mounted.filter((entry) => entry !== ''))) {
      if (volumes.phase !== 'ready') {
        items.push(this.t(KEYS.itemVolumeMaybe, { name: volume }));
      } else if (!volumes.rows.includes(volume)) {
        items.push(this.t(KEYS.itemVolume, { name: volume }));
      }
    }
    if (this.network.value === '') {
      const networks = this.networks();
      if (networks.phase !== 'ready') {
        items.push(this.t(KEYS.itemNetworkMaybe, { name }));
      } else if (!networks.rows.some((row) => row.label === name)) {
        items.push(this.t(KEYS.itemNetwork, { name }));
      }
    }
    return items.join(', ');
  });

  readonly canClose = (): boolean | Promise<boolean> =>
    !this.filled() ||
    this.confirms.confirm({
      title: this.t(KEYS.leaveTitle),
      text: this.t(KEYS.leaveText),
      confirmLabel: this.t(KEYS.leaveConfirm),
      cancelLabel: this.t(KEYS.leaveStay),
      destructive: true,
    });

  constructor() {
    for (const control of [
      this.image,
      this.name,
      this.network,
      this.port,
      this.serverPort,
      this.memory,
      this.cpu,
      this.restart,
    ]) {
      this.watch(control);
    }
    this.destroyRef.onDestroy(() => {
      this.gone = true;
      this.wipe();
    });
    void this.loadVolumes();
    void this.loadNetworks();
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

  errorOf(spot: Spot): string | null {
    const finding = this.refused().get(spot)?.finding;
    return finding === undefined ? null : this.t(finding.key ?? finding.code ?? '', finding.params);
  }

  invalid(spot: Spot): '' | null {
    return this.refused().has(spot) ? '' : null;
  }

  addPair(list: PairList): void {
    if (this.pairsFull()) {
      return;
    }
    const row = this.pairRow('', '');
    this.pairsOf(list).update((rows) => [...rows, row]);
    this.forget(list);
    this.focusRow(row.id);
  }

  removePair(list: PairList, row: PairRow): void {
    this.pairsOf(list).update((rows) => rows.filter((held) => held !== row));
    this.forget(list);
    this.forget(row.name);
    this.forget(row.value);
    this.touch();
  }

  addVolume(): void {
    if (this.volumesFull()) {
      return;
    }
    const row = this.volumeRow();
    this.heldVolumes.update((rows) => [...rows, row]);
    this.forget('volumes');
    this.focusRow(row.id);
  }

  removeVolume(row: VolumeRow): void {
    this.heldVolumes.update((rows) => rows.filter((held) => held !== row));
    this.forget('volumes');
    this.forget(row.name);
    this.forget(row.target);
    this.touch();
  }

  paste(event: Event, list: PairList, row: PairRow): void {
    const text = (event as ClipboardEvent).clipboardData?.getData('text/plain');
    const pairs = text ? pastedPairs(text) : null;
    if (pairs === null) {
      return;
    }
    event.preventDefault();
    const replaced = !filledPair(row);
    const total = this.variables().length + this.secrets().length;
    if (total + pairs.length - (replaced ? 1 : 0) > ROWS_MAX) {
      this.show([{ path: list, key: TOO_MANY_ERROR, params: { most: ROWS_MAX } }], null);
      return;
    }
    const added = pairs.map((pair) => this.pairRow(pair.name, pair.value));
    this.pairsOf(list).update((rows) => {
      const at = rows.indexOf(row);
      return [...rows.slice(0, replaced ? at : at + 1), ...added, ...rows.slice(at + 1)];
    });
    this.forget(list);
    this.touch();
    const last = added.at(-1);
    if (last !== undefined) {
      this.focusRow(last.id);
    }
  }

  async create(): Promise<void> {
    if (!this.ready()) {
      return;
    }
    const sent: Sent = {
      variables: this.variables().filter(filledPair),
      secrets: this.secrets().filter(filledPair),
      volumes: this.volumes().filter(filledVolume),
    };
    this.refused.set(new Map());
    this.heldGeneral.set([]);
    if (this.refuseIncomplete(sent)) {
      return;
    }
    this.heldPending.set(true);
    this.idempotencyKey ??= newIdempotencyKey();
    const envelope = await answerOf<unknown>(
      this.client,
      CONTAINER_CREATE,
      this.body(sent),
      this.idempotencyKey,
    );
    this.heldPending.set(false);
    if (!envelope.ok) {
      this.refuse(envelope.error, sent);
      return;
    }
    this.idempotencyKey = null;
    await this.accepted(envelope.data);
  }

  leave(): void {
    this.wipe();
    this.goToList();
  }

  private async accepted(data: unknown): Promise<void> {
    const title = this.t(KEYS.title);
    this.wipe();
    if (!this.gone) {
      this.goToList();
    }
    if (isTaskRef(data)) {
      const outcome = await this.tasks.follow(data, { title });
      if (!outcome?.ok) {
        return;
      }
    }
    this.toasts.success(this.t(DONE_KEY, { action: title }));
  }

  private goToList(): void {
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.screen({ screen: CONTAINER_LIST, params: {} });
      return;
    }
    this.navigation.leave();
  }

  private body(sent: Sent): NewContainer {
    const body: NewContainer = {
      image: this.image.value.trim(),
      name: this.name.value.trim(),
      variables: sent.variables.map(pairOf),
      secrets: sent.secrets.map(pairOf),
      volumes: sent.volumes.map(mountOf),
      restart: this.restart.value,
    };
    if (this.network.value !== '') {
      body.network = this.network.value;
    }
    if (this.port.value !== null) {
      body.port = this.port.value;
      if (this.serverPort.value !== null) {
        body.serverPort = this.serverPort.value;
      }
    }
    if (this.memory.value !== null) {
      body.memory = this.memory.value;
    }
    if (this.cpu.value !== null) {
      body.cpu = this.cpu.value;
    }
    return body;
  }

  private refuseIncomplete(sent: Sent): boolean {
    const findings = new Map<Spot, Refused>();
    for (const row of [...sent.variables, ...sent.secrets]) {
      if (row.name.value.trim() === '') {
        findings.set(row.name, {
          finding: { path: 'name', key: KEYS.nameless },
          section: 'settings',
        });
      }
    }
    for (const row of sent.volumes) {
      const mount = mountOf(row);
      if (mount.name === '') {
        findings.set(row.name, {
          finding: { path: 'name', key: KEYS.volumeless },
          section: 'files',
        });
      }
      if (mount.target === '') {
        findings.set(row.target, {
          finding: { path: 'target', key: TARGET_ERROR },
          section: 'files',
        });
      }
    }
    if (findings.size === 0) {
      return false;
    }
    this.refused.set(findings);
    this.reveal();
    return true;
  }

  private refuse(error: CallError, sent: Sent): void {
    if (this.gone) {
      this.toasts.danger(describeError(this.i18n, error), { title: this.t(KEYS.title) });
      return;
    }
    const fields: FieldError[] = error.fields?.length ? error.fields : [{ path: '' }];
    const findings = fields.map((field) =>
      field.code || field.key
        ? field
        : { ...field, code: error.code, key: error.key, params: field.params ?? error.params },
    );
    this.show(findings, sent);
  }

  private show(findings: FieldError[], sent: Sent | null): void {
    const refused = new Map(this.refused());
    const general: FieldError[] = [];
    for (const finding of findings) {
      const placed = this.placeOf(finding.path, sent);
      if (placed === null) {
        general.push(finding);
      } else if (!refused.has(placed.spot)) {
        refused.set(placed.spot, { finding, section: placed.section });
      }
    }
    this.refused.set(refused);
    this.heldGeneral.set(general);
    this.reveal();
  }

  private placeOf(path: string, sent: Sent | null): Placed | null {
    const fields: Record<string, Placed> = {
      image: { spot: this.image, section: 'container' },
      name: { spot: this.name, section: 'container' },
      port: { spot: this.port, section: 'access' },
      network: { spot: this.network, section: 'access' },
      memory: { spot: this.memory, section: 'limits' },
      cpu: { spot: this.cpu, section: 'limits' },
      restart: { spot: this.restart, section: 'limits' },
    };
    if (this.port.value !== null) {
      fields['serverPort'] = { spot: this.serverPort, section: 'access' };
    }
    if (Object.hasOwn(fields, path)) {
      return fields[path];
    }
    const row = rowPathOf(path);
    if (row === null) {
      return null;
    }
    if (row.list === 'volumes') {
      if (row.index === null) {
        return { spot: 'volumes', section: 'files' };
      }
      const volume = sent?.volumes[row.index];
      if (volume === undefined || !this.volumes().includes(volume)) {
        return null;
      }
      return { spot: row.part === 'target' ? volume.target : volume.name, section: 'files' };
    }
    if (row.index === null) {
      return { spot: row.list, section: 'settings' };
    }
    const pair = sent?.[row.list][row.index];
    if (pair === undefined || !this.pairsOf(row.list)().includes(pair)) {
      return null;
    }
    return { spot: row.part === 'value' ? pair.value : pair.name, section: 'settings' };
  }

  private reveal(): void {
    const open: Partial<Record<Section, boolean>> = {};
    for (const { section } of this.refused().values()) {
      open[section] = true;
    }
    this.folded.update((held) => ({ ...held, ...open }));
    afterNextRender(
      () => {
        const root = this.element.nativeElement;
        const first = root.querySelector('[data-invalid]');
        if (first === null) {
          root.querySelector('keel-findings')?.scrollIntoView({ block: 'nearest' });
          return;
        }
        first.querySelector<HTMLElement>(FOCUSABLE)?.focus();
      },
      { injector: this.injector },
    );
  }

  private focusRow(id: number): void {
    afterNextRender(
      () => {
        this.element.nativeElement
          .querySelector(`[data-row="${id}"]`)
          ?.querySelector<HTMLElement>(FOCUSABLE)
          ?.focus();
      },
      { injector: this.injector },
    );
  }

  private pairsOf(list: PairList): WritableSignal<PairRow[]> {
    return list === 'variables' ? this.heldVariables : this.heldSecrets;
  }

  private pairRow(name: string, value: string): PairRow {
    const row: PairRow = { id: ++this.lastRow, name: textControl(), value: textControl() };
    row.name.setValue(name);
    row.value.setValue(value);
    this.watch(row.name);
    this.watch(row.value);
    return row;
  }

  private volumeRow(): VolumeRow {
    const name = new FormControl<string | null>(null);
    const target = textControl();
    const readOnly = new FormControl(false, { nonNullable: true });
    this.watch(name);
    this.watch(target);
    this.watch(readOnly);
    const options = computed<PhxSelectOption<string>[]>(() => {
      this.revision();
      const listing = this.volumeNames();
      const known = listing.phase === 'ready' ? listing.rows : [];
      const found: PhxSelectOption<string>[] = known.map((entry) => ({
        value: entry,
        label: entry,
      }));
      for (const extra of [name.value ?? '', this.typed().trim()]) {
        if (extra !== '' && !found.some((option) => option.value === extra)) {
          found.push({ value: extra, label: extra, hint: this.t(KEYS.volumeNew) });
        }
      }
      return found;
    });
    return { id: ++this.lastRow, name, target, readOnly, options };
  }

  private watch(control: AbstractControl): void {
    control.valueChanges.pipe(takeUntilDestroyed(this.destroyRef)).subscribe(() => {
      this.forget(control);
      if (control === this.port) {
        this.forget(this.serverPort);
      }
      this.touch();
    });
  }

  private touch(): void {
    this.revision.update((held) => held + 1);
  }

  private forget(spot: Spot): void {
    if (!this.refused().has(spot)) {
      return;
    }
    const next = new Map(this.refused());
    next.delete(spot);
    this.refused.set(next);
  }

  private filled(): boolean {
    return (
      [this.image.value, this.name.value, this.network.value].some((value) => value !== '') ||
      [this.port, this.serverPort, this.memory, this.cpu].some(
        (control) => control.value !== null,
      ) ||
      this.restart.value !== 'always' ||
      [...this.variables(), ...this.secrets()].some(filledPair) ||
      this.volumes().some(filledVolume)
    );
  }

  private wipe(): void {
    for (const row of [...this.variables(), ...this.secrets()]) {
      row.value.setValue('', { emitEvent: false });
      row.name.setValue('', { emitEvent: false });
    }
    this.heldVariables.set([]);
    this.heldSecrets.set([]);
    this.heldVolumes.set([]);
    for (const control of [this.image, this.name, this.network]) {
      control.setValue('', { emitEvent: false });
    }
    for (const control of [this.port, this.serverPort, this.memory, this.cpu]) {
      control.setValue(null, { emitEvent: false });
    }
    this.restart.setValue('always', { emitEvent: false });
    this.idempotencyKey = null;
    this.refused.set(new Map());
    this.heldGeneral.set([]);
    this.revision.update((held) => held + 1);
  }

  private async loadVolumes(): Promise<void> {
    const envelope = await answerOf<{ data: { name: string }[] }>(this.client, VOLUME_LIST, {
      page: 1,
      pageSize: VOLUMES_PAGE,
      sort: { key: 'name', dir: 'asc' },
    });
    this.heldVolumeNames.set(
      envelope.ok
        ? { phase: 'ready', rows: [...new Set(envelope.data.data.map((row) => row.name))] }
        : { phase: 'failed', reason: describeError(this.i18n, envelope.error) },
    );
  }

  private async loadNetworks(): Promise<void> {
    const envelope = await answerOf<{ data: Choice[] }>(this.client, NETWORK_OPTIONS, {
      limit: NETWORKS_PAGE,
    });
    this.heldNetworks.set(
      envelope.ok
        ? {
            phase: 'ready',
            rows: envelope.data.data.map(({ value, label }) => ({ value, label })),
          }
        : { phase: 'failed', reason: describeError(this.i18n, envelope.error) },
    );
  }
}
