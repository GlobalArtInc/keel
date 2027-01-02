import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import { FormControl, FormGroup, ReactiveFormsModule, type AbstractControl } from '@angular/forms';
import { KeelI18n, keyedOptions } from '@globalart/keel/client';
import {
  KeelFindingsComponent,
  RECOMPUTE_DEBOUNCE_MS,
  REQUIRED_KEY,
  RemoteOptions,
  isObject,
  newIdempotencyKey,
  onceOf,
  propertiesOf,
  toSelectOption,
  unreachable,
} from '@globalart/keel/forms';
import type { CallError, Descriptor, Envelope, FieldError } from '@globalart/keel/meta';
import {
  DONE_KEY,
  KEEL_WORKSPACE,
  KeelNavigation,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxFieldErrorComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxModalService,
  PhxNumberFieldComponent,
  PhxPropListComponent,
  PhxRadioComponent,
  PhxRadioGroupComponent,
  PhxSelectComponent,
  PhxToastService,
  type PhxProp,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import {
  Subject,
  catchError,
  distinctUntilChanged,
  filter,
  firstValueFrom,
  forkJoin,
  map,
  merge,
  Observable,
  of,
  startWith,
  switchMap,
  tap,
  timer,
} from 'rxjs';
import {
  ACCOUNT_OPTIONS,
  IMAGE_OPTIONS,
  MACHINE_CREATE,
  MACHINE_FORM,
  MACHINE_GET,
  NETWORK_GET,
  NODE_GET,
  type FormAnswer,
  type FormNode,
  type ImageCard,
  type MachineDraft,
  type MachineField,
  type MachineScope,
  type Placed,
  addressOptions,
  allChoices,
  allImages,
  answered,
  callError,
  createBody,
  decodeAddress,
  formValues,
  gibOf,
  imageCards,
  patchOf,
  placeErrors,
  poolsOf,
  tenthDown,
  tenthUp,
} from './machine-new';
import { MachinePasswordComponent, type MachinePassword } from './password.component';

interface Created {
  id: string;
  login: string;
}

interface NodeFacts {
  name: string;
  threads?: number | null;
}

interface NetworkFacts {
  bridge: string;
  vlan?: number | null;
}

interface Recomputed {
  sent: MachineDraft;
  answer: FormAnswer | null;
  error: CallError | null;
}

type MachineControls = { [Name in MachineField]: FormControl<MachineDraft[Name]> };

type Texts = Partial<Record<MachineField, string>>;

const NOTHING_PLACED: Placed = { fields: {}, unplaced: [] };

const GIB_PER_TIB = 1024;
const DISKS_IN_THE_TRASH = 'vm.disk.error.trash';
const NOTHING_ANSWERED: FormAnswer = { options: {}, limits: {}, pools: [] };

const TRIGGERS: readonly (readonly [MachineField, string])[] = [
  ['account', 'account'],
  ['image', 'source'],
  ['vcpu', 'vcpu'],
  ['memoryGib', 'memoryMib'],
  ['diskGib', 'diskMib'],
  ['network', 'network'],
  ['node', 'node'],
  ['storage', 'storage'],
];

function control<T>(value: T): FormControl<T> {
  return new FormControl<T>(value, { nonNullable: true });
}

function machineControls(): MachineControls {
  return {
    account: control<string | null>(null),
    image: control<string | null>(null),
    name: control(''),
    vcpu: control<number | null>(2),
    memoryGib: control<number | null>(4),
    diskGib: control<number | null>(40),
    network: control<string | null>(null),
    address4: control<string | null>(null),
    address6: control<string | null>(null),
    keys: control(''),
    password: control(true),
    sshPassword: control<boolean | null>(null),
    userData: control(''),
    start: control(true),
    node: control<string | null>(null),
    storage: control<string | null>(null),
  };
}

function described(descriptor: Descriptor | undefined): Descriptor {
  if (descriptor === undefined) {
    throw new TypeError(`${MACHINE_CREATE} has no descriptor`);
  }
  return descriptor;
}

@Component({
  selector: 'vm-machine-new',
  imports: [
    ReactiveFormsModule,
    KeelFindingsComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxFieldErrorComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxNumberFieldComponent,
    PhxPropListComponent,
    PhxRadioComponent,
    PhxRadioGroupComponent,
    PhxSelectComponent,
  ],
  templateUrl: './machine-new.component.html',
  styleUrl: './machine-new.component.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MachineNewComponent {
  private readonly context = injectKeelViewContext();
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly modals = inject(PhxModalService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly destroyRef = inject(DestroyRef);

  private readonly descriptor = described(this.context.descriptor);
  private readonly client = this.context.client;
  protected readonly scope: MachineScope = scopeOf(this.descriptor);
  protected readonly group = new FormGroup<MachineControls>(machineControls());
  protected readonly login = new FormControl({ value: '', disabled: true }, { nonNullable: true });
  protected readonly accounts = this.scope.account
    ? new RemoteOptions(this.client, ACCOUNT_OPTIONS, {})
    : null;

  protected readonly draft = toSignal(
    this.group.valueChanges.pipe(map(() => this.group.getRawValue())),
    { initialValue: this.group.getRawValue() },
  );
  protected readonly answer = signal<FormAnswer>(NOTHING_ANSWERED);
  protected readonly cards = signal<readonly ImageCard[] | null>(null);
  protected readonly pending = signal(false);
  protected readonly addressing = signal(false);
  private readonly attempted = signal(false);
  private readonly refused = signal<Placed>(NOTHING_PLACED);
  private readonly stale = signal<Placed>(NOTHING_PLACED);
  private readonly imageFailure = signal<CallError | null>(null);
  private readonly hintFailure = signal<CallError | null>(null);

  private readonly refresh = new Subject<string>();
  private changed: string | null = null;
  private applying = false;
  private opened = false;
  private created = false;
  private idempotencyKey: string | null = null;

  private readonly nodeId = computed(() =>
    this.scope.placement ? (this.draft().node ?? this.answer().place?.node ?? null) : null,
  );
  private readonly networkId = computed(() => (this.scope.placement ? this.draft().network : null));
  private readonly node = toSignal(
    toObservable(this.nodeId).pipe(
      distinctUntilChanged(),
      switchMap((id) => this.hint<NodeFacts>(NODE_GET, id)),
    ),
    { initialValue: null },
  );
  private readonly network = toSignal(
    toObservable(this.networkId).pipe(
      distinctUntilChanged(),
      switchMap((id) => this.hint<NetworkFacts>(NETWORK_GET, id)),
    ),
    { initialValue: null },
  );

  private readonly image = computed(() => {
    const image = this.answer().image;
    return image && image.id === this.draft().image ? image : null;
  });
  private readonly imageName = computed(() => {
    const card = this.cards()?.find((card) => card.value === this.draft().image);
    return card?.title ?? null;
  });

  private readonly checks = computed<Partial<Record<MachineField, FieldError>>>(() => {
    const draft = this.draft();
    const limits = this.answer().limits;
    const found: Partial<Record<MachineField, FieldError>> = {};
    const required: readonly (readonly [MachineField, boolean])[] = [
      ['image', draft.image === null],
      ['name', draft.name.trim() === ''],
      ['vcpu', draft.vcpu === null],
      ['memoryGib', draft.memoryGib === null],
      ['diskGib', draft.diskGib === null],
      ['network', draft.network === null],
    ];
    for (const [name, missing] of required) {
      if (missing) {
        found[name] = { path: name, key: REQUIRED_KEY, params: { property: name } };
      }
    }
    const over = (name: MachineField, id: string, asked: number | null, unit: number): void => {
      const limit = limits[id];
      if (limit !== undefined && asked !== null && asked * unit > limit.free) {
        const { max, free, until } = limit;
        found[name] = until
          ? { path: name, key: DISKS_IN_THE_TRASH, params: { max, until } }
          : { path: name, key: `vm.machine.error.limit.${id}`, params: { max, free } };
      }
    };
    over('vcpu', 'vcpu', draft.vcpu, 1);
    over('memoryGib', 'memory', draft.memoryGib, 1024);
    over('diskGib', 'disk', draft.diskGib, 1024);
    const image = this.image();
    if (image && draft.diskGib !== null && draft.diskGib * 1024 < image.minDiskMib) {
      const key = 'vm.machine.error.small_disk';
      found.diskGib = { path: 'diskGib', key, params: { min: image.minDiskMib } };
    }
    const ipv4 = limits['ipv4'];
    const address = decodeAddress(draft.address4);
    if (ipv4 && ipv4.free === 0 && address !== null && address.ip === null) {
      const key = 'vm.machine.error.limit.ipv4';
      found.address4 = { path: 'ip4', key, params: { max: ipv4.max, free: ipv4.free } };
    }
    return found;
  });

  protected readonly errors = computed<Texts>(() => {
    const texts: Texts = {};
    const attempted = this.attempted();
    for (const [name, finding] of entriesOf(this.checks())) {
      if (attempted || finding.key !== REQUIRED_KEY) {
        texts[name] = this.say(finding);
      }
    }
    for (const placed of [this.stale(), this.refused()]) {
      for (const [name, finding] of entriesOf(placed.fields)) {
        texts[name] = this.say(finding);
      }
    }
    return texts;
  });

  protected readonly banner = computed<FieldError[]>(() => {
    const findings = [...this.stale().unplaced, ...this.refused().unplaced];
    for (const failure of [this.imageFailure(), this.hintFailure(), this.accounts?.failure()]) {
      if (failure) {
        findings.push({ path: '', key: failure.key, params: failure.params });
      }
    }
    const machines = this.answer().limits['machines'];
    if (machines && machines.free === 0) {
      const key = 'vm.machine.error.limit.machines';
      findings.push({ path: '', key, params: { max: machines.max, free: machines.free } });
    }
    return findings;
  });

  protected readonly networkOptions = computed(() => this.optionsOf('network'));
  protected readonly nodeOptions = computed(() => this.optionsOf('node'));
  protected readonly storageOptions = computed(() => this.optionsOf('storage'));
  protected readonly pools4 = computed(() => poolsOf(this.answer().pools, 4));
  protected readonly pools6 = computed(() => poolsOf(this.answer().pools, 6));
  protected readonly options4 = computed(() => addressOptions(this.i18n, this.answer().pools, 4));
  protected readonly options6 = computed(() => addressOptions(this.i18n, this.answer().pools, 6));

  protected readonly pool4Hint = computed(() =>
    this.scope.placement ? this.poolHint(this.draft().address4) : null,
  );
  protected readonly pool6Hint = computed(() =>
    this.scope.placement ? this.poolHint(this.draft().address6) : null,
  );

  protected readonly sshChecked = computed(
    () => this.draft().sshPassword ?? this.draft().keys.trim() === '',
  );

  protected readonly vcpuHint = computed(() => {
    if (!this.scope.placement) {
      return this.freeHint('vcpu', false);
    }
    const node = this.node();
    return node?.threads
      ? this.i18n.t('vm.machine.new.threads', { node: node.name, count: node.threads })
      : null;
  });

  protected readonly memoryHint = computed(() => {
    if (!this.scope.placement) {
      return this.freeHint('memory', true);
    }
    const node = this.chosenNode() ?? this.roomiestNode();
    const free = node?.freeMemoryMib;
    return node && typeof free === 'number' ? this.freeOn(node.name, free) : null;
  });

  protected readonly diskHint = computed(() => {
    const parts: string[] = [];
    const free = this.scope.placement ? null : this.freeHint('disk', true);
    if (free !== null) {
      parts.push(free);
    }
    const image = this.image();
    const name = this.imageName();
    if (image && name !== null) {
      const size = this.size(tenthUp(gibOf(image.minDiskMib)));
      parts.push(this.i18n.t('vm.machine.new.minDisk', { image: name, size }));
    }
    return parts.join('. ') || null;
  });

  protected readonly networkHint = computed(() => {
    const network = this.network();
    if (!network) {
      return null;
    }
    const key = network.vlan ? 'vm.machine.new.bridgeVlan' : 'vm.machine.new.bridge';
    return this.i18n.t(key, { bridge: network.bridge, vlan: network.vlan });
  });

  protected readonly nodePlaceholder = computed(() => this.automatic(this.nodeName()));
  protected readonly storagePlaceholder = computed(() => this.automatic(this.storageName()));

  protected readonly storageHint = computed(() => {
    const node = this.chosenNode();
    const chosen = this.draft().storage ?? this.answer().place?.storage;
    const room = node?.storages?.find((storage) => storage.id === chosen);
    return node && room
      ? this.freeOn(node.name, room.freeMib)
      : this.i18n.t('vm.machine.hint.storage');
  });

  protected readonly summary = computed<PhxProp[]>(() => {
    const draft = this.draft();
    const t = (key: string): string => this.i18n.t(key);
    const none = '—';
    const items: PhxProp[] = [
      { label: t('vm.machine.system'), value: this.imageName() ?? none },
      { label: t('vm.machine.vcpu'), value: draft.vcpu === null ? none : String(draft.vcpu) },
      {
        label: t('vm.machine.memory'),
        value: draft.memoryGib === null ? none : this.size(draft.memoryGib),
      },
      {
        label: t('vm.machine.column.disk'),
        value: draft.diskGib === null ? none : this.size(draft.diskGib),
      },
    ];
    if (this.scope.placement) {
      const name = this.nodeName() ?? (this.unfit().length > 0 ? t('vm.machine.new.noNode') : null);
      items.push({ label: t('vm.machine.node'), value: name ?? none });
    }
    items.push({ label: t('vm.machine.column.address'), value: this.address() ?? none });
    return items;
  });

  protected readonly unfit = computed<string[]>(() => {
    const draft = this.draft();
    const { nodes, place } = this.answer();
    const asked = [draft.image, draft.network, draft.vcpu, draft.memoryGib, draft.diskGib];
    if (!this.scope.placement || place || asked.includes(null)) {
      return [];
    }
    return (nodes ?? [])
      .filter((node) => node.reason)
      .map((node) => `${node.name}: ${node.reason}`);
  });

  protected readonly left = computed<string | null>(() => {
    const draft = this.draft();
    const limits = this.answer().limits;
    if (this.scope.placement || Object.keys(this.checks()).some((name) => name !== 'name')) {
      return null;
    }
    const parts: string[] = [];
    const rest = (id: string, taken: number): number | null => {
      const limit = limits[id];
      return limit === undefined ? null : Math.max(0, limit.free - taken);
    };
    const machines = rest('machines', 1);
    if (machines !== null) {
      parts.push(this.i18n.t('vm.machine.new.leftMachines', { number: machines }));
    }
    const vcpu = rest('vcpu', draft.vcpu ?? 0);
    if (vcpu !== null) {
      parts.push(this.i18n.t('vm.machine.new.leftVcpu', { number: vcpu }));
    }
    const memory = rest('memory', (draft.memoryGib ?? 0) * 1024);
    if (memory !== null) {
      const size = this.size(tenthDown(gibOf(memory)));
      parts.push(this.i18n.t('vm.machine.new.leftMemory', { size }));
    }
    const disk = rest('disk', (draft.diskGib ?? 0) * 1024);
    if (disk !== null) {
      const size = this.size(tenthDown(gibOf(disk)));
      parts.push(this.i18n.t('vm.machine.new.leftDisk', { size }));
    }
    return parts.length === 0
      ? null
      : this.i18n.t('vm.machine.new.left', { list: parts.join(', ') });
  });

  protected readonly title = computed(() =>
    this.i18n.t(this.descriptor.ui?.title ?? this.descriptor.name),
  );
  protected readonly submitLabel = computed(() =>
    this.i18n.t(this.descriptor.ui?.submit ?? 'vm.machine.create.submit'),
  );
  protected readonly closable = computed(() => this.workspace?.canLeave() ?? true);

  protected readonly confirmDismiss = (): boolean | Promise<boolean> =>
    !this.unsaved() || (this.workspace?.confirmDiscard?.() ?? true);

  constructor() {
    this.follow();
    this.recompute();
    this.offerImages();
    this.destroyRef.onDestroy(() => this.accounts?.destroy());
  }

  unsaved(): boolean {
    return !this.created && this.group.dirty;
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected setSsh(checked: boolean): void {
    this.group.controls.sshPassword.setValue(checked);
    this.group.controls.sshPassword.markAsDirty();
  }

  protected leave(): void {
    this.navigation.leave();
  }

  protected async submit(): Promise<void> {
    if (this.created || this.pending() || this.addressing()) {
      return;
    }
    this.attempted.set(true);
    if (Object.keys(this.checks()).length > 0) {
      return;
    }
    this.pending.set(true);
    this.refused.set(NOTHING_PLACED);
    this.idempotencyKey ??= newIdempotencyKey();
    const body = createBody(this.group.getRawValue(), this.scope);
    const envelope = await firstValueFrom(
      this.client.call<Created>(
        MACHINE_CREATE,
        body,
        keyedOptions(this.descriptor, this.idempotencyKey),
      ),
    ).catch((error: unknown): Envelope<Created> => ({ ok: false, error: unreachable(error) }));
    this.pending.set(false);
    if (!envelope.ok) {
      this.refused.set(placeErrors(envelope.error));
      this.refresh.next(this.changed === 'network' ? 'network' : 'account');
      return;
    }
    this.idempotencyKey = null;
    this.finish(envelope.data);
  }

  private finish(data: Created): void {
    this.created = true;
    this.toasts.success(this.i18n.t(DONE_KEY, { action: this.title() }));
    const password = onceOf(this.descriptor, data).find((row) => row.path === 'password');
    if (password === undefined) {
      this.show(data.id);
      return;
    }
    const name = this.group.controls.name.value.trim();
    const dialog = this.modals.open<MachinePasswordComponent, MachinePassword, void>(
      MachinePasswordComponent,
      {
        data: { login: data.login, password: password.value },
        title: this.i18n.t('vm.machine.new.password.title', { name }),
        width: 560,
        closeOnEscape: false,
        closeOnBackdrop: false,
      },
    );
    let gone = this.destroyRef.destroyed;
    this.destroyRef.onDestroy(() => (gone = true));
    dialog.afterClosed.subscribe(() => {
      if (!gone) {
        this.show(data.id);
      }
    });
  }

  private show(id: string): void {
    void this.navigation.replace({ screen: MACHINE_GET, params: { id } });
  }

  private follow(): void {
    const controls: [string, AbstractControl][] = Object.entries(this.group.controls);
    for (const [name, held] of controls) {
      held.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
        if (this.applying) {
          return;
        }
        const field = name as MachineField;
        this.refused.update((placed) => without(placed, field));
        this.stale.update((placed) => without(placed, field));
      });
    }
  }

  private recompute(): void {
    const changes = TRIGGERS.map(([name, wire]) => {
      const held: AbstractControl = this.group.controls[name];
      return held.valueChanges.pipe(
        filter(() => !this.applying),
        map(() => wire),
      );
    });
    merge(this.refresh, ...changes)
      .pipe(
        startWith('account'),
        tap((wire) => {
          if (this.changed !== 'network' || wire === 'account') {
            this.changed = wire;
          }
          this.addressing.set(this.changed === 'network');
        }),
        switchMap(() => timer(RECOMPUTE_DEBOUNCE_MS).pipe(switchMap(() => this.requested()))),
        takeUntilDestroyed(),
      )
      .subscribe((recomputed) => this.apply(recomputed));
  }

  private requested(): Observable<Recomputed> {
    const sent = this.group.getRawValue();
    const body = { values: formValues(sent, this.scope), changed: this.changed };
    return answered<FormAnswer>(this.client, MACHINE_FORM, body).pipe(
      map((answer): Recomputed => ({ sent, answer, error: null })),
      catchError((error: unknown) =>
        of<Recomputed>({ sent, answer: null, error: callError(error) }),
      ),
    );
  }

  private apply({ sent, answer, error }: Recomputed): void {
    this.addressing.set(false);
    if (answer === null) {
      this.stale.set(error === null ? NOTHING_PLACED : placeErrors(error));
      return;
    }
    this.changed = null;
    this.stale.set(NOTHING_PLACED);
    this.applying = true;
    this.group.patchValue(patchOf(answer.values ?? {}, sent, this.group.getRawValue()));
    this.login.setValue(answer.image?.login ?? '');
    this.applying = false;
    this.answer.set(answer);
    if (!this.opened) {
      this.opened = true;
      const networks = answer.options['network'] ?? [];
      if (networks.length === 1 && this.group.controls.network.value === null) {
        this.group.controls.network.setValue(networks[0].value);
      }
    }
  }

  private offerImages(): void {
    const account = this.group.controls.account;
    let first = true;
    account.valueChanges
      .pipe(
        startWith(account.value),
        distinctUntilChanged(),
        switchMap((chosen) => {
          const scope = chosen === null ? {} : { account: chosen };
          return forkJoin({
            choices: allChoices(this.client, IMAGE_OPTIONS, scope),
            rows: allImages(this.client),
          }).pipe(
            map((found) => ({ ...found, error: null })),
            catchError((error: unknown) => of({ choices: [], rows: [], error: callError(error) })),
          );
        }),
        takeUntilDestroyed(),
      )
      .subscribe(({ choices, rows, error }) => {
        this.imageFailure.set(error);
        const cards = imageCards(choices, rows);
        this.cards.set(cards);
        const image = this.group.controls.image;
        if (!cards.some((card) => card.value === image.value)) {
          image.setValue(first ? (cards[0]?.value ?? null) : null);
        }
        first = false;
      });
  }

  private hint<T>(func: string, id: string | null) {
    this.hintFailure.set(null);
    if (id === null) {
      return of(null);
    }
    return answered<T>(this.client, func, { id }).pipe(
      catchError((error: unknown) => {
        this.hintFailure.set(callError(error));
        return of(null);
      }),
    );
  }

  private optionsOf(field: string): PhxSelectOption<string>[] {
    return (this.answer().options[field] ?? []).map(toSelectOption);
  }

  private chosenNode(): FormNode | null {
    const id = this.draft().node ?? this.answer().place?.node;
    return this.answer().nodes?.find((node) => node.id === id) ?? null;
  }

  private roomiestNode(): FormNode | null {
    return (this.answer().nodes ?? []).reduce<FormNode | null>(
      (best, node) => ((node.freeMemoryMib ?? -1) > (best?.freeMemoryMib ?? -1) ? node : best),
      null,
    );
  }

  private nodeName(): string | null {
    return this.chosenNode()?.name ?? null;
  }

  private freeOn(node: string, mib: number): string {
    const gib = gibOf(mib);
    const size =
      gib >= GIB_PER_TIB
        ? this.i18n.t('vm.machine.unit.tib', { number: this.number(tenthDown(gib / GIB_PER_TIB)) })
        : this.size(tenthDown(gib));
    return this.i18n.t('vm.machine.new.freeOn', { node, size });
  }

  private storageName(): string | null {
    const id = this.draft().storage ?? this.answer().place?.storage;
    return this.answer().options['storage']?.find((choice) => choice.value === id)?.label ?? null;
  }

  private automatic(name: string | null): string {
    return name === null
      ? this.i18n.t('vm.machine.new.automatic')
      : this.i18n.t('vm.machine.new.auto', { name });
  }

  private poolHint(value: string | null): string | null {
    const id = decodeAddress(value)?.pool;
    const pool = this.answer().pools.find((pool) => pool.id === id);
    return pool ? this.i18n.t('vm.machine.new.fromPool', { subnet: pool.subnet }) : null;
  }

  private address(): string | null {
    const draft = this.draft();
    for (const value of [draft.address4, draft.address6]) {
      const address = decodeAddress(value);
      if (address === null) {
        continue;
      }
      const pool = this.answer().pools.find((pool) => pool.id === address.pool);
      const version4 = pool && !pool.subnet.includes(':');
      return address.ip ?? (version4 ? pool.next : null) ?? this.i18n.t('vm.machine.new.firstFree');
    }
    return null;
  }

  private number(value: number): string {
    const lang = this.i18n.lang() ?? undefined;
    return new Intl.NumberFormat(lang, { maximumFractionDigits: 1 }).format(value);
  }

  private size(gib: number): string {
    return this.i18n.t('vm.machine.unit.gib', { number: this.number(gib) });
  }

  private moment(at: string): string {
    const lang = this.i18n.lang() ?? undefined;
    const format: Intl.DateTimeFormatOptions = { dateStyle: 'medium', timeStyle: 'short' };
    return new Intl.DateTimeFormat(lang, format).format(new Date(at));
  }

  private freeHint(id: string, sized: boolean): string | null {
    const limit = this.answer().limits[id];
    if (limit === undefined) {
      return null;
    }
    const free = sized ? this.number(tenthDown(gibOf(limit.free))) : String(limit.free);
    const max = sized ? this.size(tenthDown(gibOf(limit.max))) : String(limit.max);
    return this.i18n.t('vm.machine.new.free', { free, max });
  }

  private say(finding: FieldError): string {
    const params = finding.params ?? {};
    const min = params['min'];
    if (finding.key === 'vm.machine.error.small_disk' && typeof min === 'number') {
      const image = this.imageName();
      const size = this.size(tenthUp(gibOf(min)));
      if (image !== null) {
        return this.i18n.t('vm.machine.new.error.minDisk', { image, size });
      }
    }
    const until = params['until'];
    if (finding.key === DISKS_IN_THE_TRASH && typeof until === 'string') {
      return this.i18n.t(DISKS_IN_THE_TRASH, { ...params, until: this.moment(until) });
    }
    const { max, free } = params;
    const sized: Record<string, string> = {
      'vm.machine.error.limit.memory': 'vm.machine.new.error.limitMemory',
      'vm.machine.error.limit.disk': 'vm.machine.new.error.limitDisk',
    };
    const key = sized[finding.key ?? ''];
    if (key !== undefined && typeof max === 'number' && typeof free === 'number') {
      return this.i18n.t(key, {
        max: this.size(tenthDown(gibOf(max))),
        free: this.size(tenthDown(gibOf(free))),
      });
    }
    return this.i18n.t(finding.key ?? finding.code ?? 'keel.error.validation', params);
  }
}

function scopeOf(descriptor: Descriptor): MachineScope {
  const params = isObject(descriptor.params) ? descriptor.params : {};
  const names = Object.keys(propertiesOf(params));
  return { account: names.includes('account'), placement: names.includes('node') };
}

function entriesOf(held: Partial<Record<MachineField, FieldError>>): [MachineField, FieldError][] {
  return Object.entries(held) as [MachineField, FieldError][];
}

function without(placed: Placed, field: MachineField): Placed {
  if (placed.fields[field] === undefined) {
    return placed;
  }
  const fields = { ...placed.fields };
  delete fields[field];
  return { ...placed, fields };
}
