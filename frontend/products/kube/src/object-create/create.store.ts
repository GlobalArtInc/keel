import { DestroyRef, Injectable, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl } from '@angular/forms';
import { KeelClient, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelNavigation, injectKeelViewContext } from '@globalart/keel/renderer';
import { PhxConfirmService, PhxToastService, type PhxSelectOption } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { callErrorOf, envelopeOf } from '../shared/call';
import { confirmLeaving } from '../shared/leaving';
import { KubeNamespaceList } from '../shared/namespaces';
import {
  CLUSTERS_LIMIT,
  CLUSTER_OPTIONS,
  CREATE,
  CREATE_CHECK,
  CREATE_KEYS,
  CREATE_START,
  LOST_KEYS,
  isAllCreated,
  isCreatable,
  isStayed,
  needsConsent,
  restOf,
  titleOf,
  type CreateProblem,
  type CreateStarted,
  type ObjectsMade,
} from './create';

export interface ClusterChoices {
  data: PhxSelectOption<string>[];
  more: boolean;
}

@Injectable()
export class KubeCreateStore {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly params = injectKeelViewContext().params;

  private turn = 0;
  private openings = 0;
  private searches = 0;
  private sent = '';
  private gone = false;

  readonly editor = new FormControl('', { nonNullable: true });
  readonly home = new FormControl<string | null>(null);
  readonly picked = new FormControl<string | null>(null);

  readonly cluster = signal(String(this.params['cluster'] ?? ''));
  readonly started = signal<CreateStarted | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly screens = signal<ReadonlySet<string>>(new Set());
  readonly unlisted = signal<CallError | null>(null);
  readonly clusters = signal<PhxSelectOption<string>[]>([]);
  readonly clustersPartial = signal(false);
  readonly clustersBusy = signal(false);
  readonly clustersFailure = signal<CallError | null>(null);
  readonly namespaces = signal<KubeNamespaceList | null>(null);
  readonly namespace = signal('');
  readonly text = signal('');
  readonly sample = signal('');
  readonly checked = signal<ObjectsMade | null>(null);
  readonly result = signal<ObjectsMade | null>(null);
  readonly problem = signal<CreateProblem | null>(null);
  readonly checking = signal(false);
  readonly creating = signal(false);
  readonly agreed = signal(false);
  readonly wasSent = signal(false);

  readonly ready = computed(() => this.started()?.refusal === null);
  readonly namespaceOptions = computed<PhxSelectOption<string>[]>(() => {
    const names = (this.namespaces()?.choices() ?? []).map((choice) => choice.name);
    const held = this.namespace();
    const listed = held !== '' && !names.includes(held) ? [held, ...names] : names;
    return listed.map((name) => ({ value: name, label: name }));
  });
  readonly unsaved = computed(() => {
    const result = this.result();
    if (result !== null && isAllCreated(result)) {
      return false;
    }
    return this.creating() || this.text() !== this.sample();
  });
  readonly checkable = computed(() => this.ready() && !this.checking() && !this.creating());
  readonly creatable = computed(() => {
    const checked = this.checked();
    return checked !== null && isCreatable(checked) && (!needsConsent(checked) || this.agreed());
  });

  constructor() {
    this.editor.valueChanges.pipe(takeUntilDestroyed()).subscribe((text) => {
      this.text.set(text);
      this.outdate();
    });
    this.home.valueChanges.pipe(takeUntilDestroyed()).subscribe((value) => {
      const namespace = value ?? '';
      if (namespace !== this.namespace()) {
        this.namespace.set(namespace);
        this.outdate();
      }
    });
    this.picked.valueChanges.pipe(takeUntilDestroyed()).subscribe((cluster) => {
      if (cluster) {
        this.cluster.set(cluster);
        void this.open();
      }
    });
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.namespaces()?.destroy();
    });
    if (this.cluster() === '') {
      void this.seekClusters('');
    } else {
      void this.open();
    }
  }

  async open(): Promise<void> {
    const cluster = this.cluster();
    const held = this.started();
    if (cluster === '' || (held !== null && held.refusal === null)) {
      return;
    }
    const sequence = ++this.openings;
    this.failure.set(null);
    void this.readFunctions();
    const answer = await envelopeOf<CreateStarted>(this.client, CREATE_START, {
      cluster,
      ...this.given('kind'),
      ...this.given('namespaces'),
    });
    if (this.gone || sequence !== this.openings) {
      return;
    }
    if (!answer.ok) {
      this.failure.set(answer.error);
      return;
    }
    this.started.set(answer.data);
    if (answer.data.refusal !== null) {
      return;
    }
    this.sample.set(answer.data.text);
    this.editor.setValue(answer.data.text);
    this.home.setValue(answer.data.namespace);
    const namespaces = new KubeNamespaceList(this.client, cluster, false);
    this.namespaces.set(namespaces);
    namespaces.ensure();
  }

  async seekClusters(search: string): Promise<void> {
    const sequence = ++this.searches;
    this.clustersBusy.set(true);
    this.clustersFailure.set(null);
    const answer = await envelopeOf<ClusterChoices>(this.client, CLUSTER_OPTIONS, {
      limit: CLUSTERS_LIMIT,
      ...(search !== '' && { search }),
    });
    if (this.gone || sequence !== this.searches) {
      return;
    }
    this.clustersBusy.set(false);
    if (!answer.ok) {
      this.clustersFailure.set(answer.error);
      return;
    }
    this.clusters.set(answer.data.data);
    if (search === '') {
      this.clustersPartial.set(answer.data.more);
    }
  }

  async check(): Promise<void> {
    if (!this.checkable()) {
      return;
    }
    this.checking.set(true);
    this.checked.set(null);
    this.agreed.set(false);
    this.problem.set(null);
    const turn = this.turn;
    const answer = await envelopeOf<ObjectsMade>(this.client, CREATE_CHECK, this.request());
    if (this.gone || turn !== this.turn) {
      return;
    }
    this.checking.set(false);
    if (answer.ok) {
      this.checked.set(answer.data);
    } else {
      this.problem.set({ kind: 'failed', error: answer.error });
    }
  }

  async create(): Promise<void> {
    if (this.creating() || !this.creatable()) {
      return;
    }
    const sent = this.text();
    const tab = this.workspace?.activeId() ?? null;
    this.creating.set(true);
    this.home.disable({ emitEvent: false });
    this.problem.set(null);
    this.wasSent.set(true);
    const answer = await firstValueFrom(
      this.client.call<ObjectsMade>(CREATE, { ...this.request(), agreed: this.agreed() }),
    ).catch(() => null);
    this.creating.set(false);
    this.home.enable({ emitEvent: false });
    if (this.gone) {
      return;
    }
    if (answer === null || (!answer.ok && LOST_KEYS.includes(answer.error.key))) {
      this.forgetCheck();
      this.problem.set({ kind: 'lost' });
    } else if (!answer.ok) {
      this.forgetCheck();
      this.problem.set({ kind: 'failed', error: answer.error });
    } else if (isStayed(answer.data)) {
      this.agreed.set(false);
      this.checked.set(answer.data);
    } else {
      this.sent = sent;
      this.forgetCheck();
      this.result.set(answer.data);
      this.follow(answer.data, tab);
    }
  }

  editRest(): void {
    const result = this.result();
    if (result === null) {
      return;
    }
    this.result.set(null);
    this.editor.setValue(restOf(this.sent, result.objects));
  }

  async clear(): Promise<void> {
    if (this.creating()) {
      return;
    }
    const edited = this.text() !== this.sample();
    if (edited && !(await confirmLeaving(this.confirms, this.i18n, CREATE_KEYS, false))) {
      return;
    }
    if (this.gone || this.creating()) {
      return;
    }
    this.problem.set(null);
    this.wasSent.set(false);
    this.editor.setValue(this.sample());
  }

  async mayLeave(): Promise<boolean> {
    if (!this.unsaved()) {
      return true;
    }
    const agreed = await confirmLeaving(this.confirms, this.i18n, CREATE_KEYS, this.creating());
    return agreed && !this.gone;
  }

  private follow(made: ObjectsMade, tab: string | null): void {
    const [only] = made.objects;
    const isShown = (this.workspace?.activeId() ?? null) === tab;
    if (made.objects.length !== 1 || made.created !== 1 || only.open === null || !isShown) {
      return;
    }
    const object = titleOf(only, (key, params) => this.i18n.t(key, params));
    this.toasts.success(this.i18n.t(CREATE_KEYS.toast, { object }));
    void this.navigation.replace(only.open);
  }

  private outdate(): void {
    this.turn += 1;
    this.checking.set(false);
    this.forgetCheck();
    if (this.problem()?.kind === 'failed') {
      this.problem.set(null);
    }
  }

  private forgetCheck(): void {
    this.checked.set(null);
    this.agreed.set(false);
  }

  private request(): Record<string, unknown> {
    const namespace = this.namespace();
    return {
      cluster: this.cluster(),
      ...(namespace !== '' && { namespace }),
      text: this.text(),
    };
  }

  private given(name: string): Record<string, string> {
    const value = this.params[name];
    return typeof value === 'string' && value !== '' ? { [name]: value } : {};
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.screens.set(new Set(listed.map((entry) => entry.name)));
      this.unlisted.set(null);
    } catch (error: unknown) {
      this.unlisted.set(callErrorOf(error));
    }
  }
}
