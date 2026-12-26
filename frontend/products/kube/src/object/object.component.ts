import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  linkedSignal,
  signal,
  viewChild,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router } from '@angular/router';
import {
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { CallError, Descriptor } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
  keyOf,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxEmptyComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxConfirmService,
  PhxPanelComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import { KubeCommandComponent } from '../cluster-connect/command.component';
import { KEYS as CONNECT_KEYS } from '../cluster-connect/connect';
import { CLUSTER_EDIT, KEYS as CLUSTER_KEYS, type Missing } from '../cluster/cluster';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { callErrorOf } from '../shared/call';
import { KubeEventTableComponent } from '../shared/event-table.component';
import { Reader } from '../shared/reader';
import { mainContainer } from '../workload/format';
import { KubeLogsComponent } from '../workload/logs.component';
import { KEYS, LOST_ERROR, type LogChoice, type LogPod } from '../workload/workload';
import { YAML_KEYS, YAML_TARGET, type YamlManager } from '../workload/yaml';
import { KubeYamlComponent } from '../workload/yaml.component';
import { KubeYamlStore } from '../workload/yaml.store';
import { ageText, eventRows, missingPart } from './format';
import {
  DELETE_ACTION,
  KIND_REASON,
  OBJECT_DELETE,
  OBJECT_GET,
  OBJECT_KEYS,
  OBJECT_MASKS,
  elsewhere,
  listOf,
  objectPick,
  objectYaml,
  podLog,
  type Deleted,
  type ObjectPage,
  type Opening,
} from './object';
import { KubeObjectOverviewComponent } from './overview.component';

export type ObjectTab = 'overview' | 'yaml' | 'events' | 'logs';

const BROKEN_KEYS: readonly string[] = [LOST_ERROR, 'keel.error.unavailable'];
const SHORT_PARTS: Readonly<Record<Missing, string>> = {
  denied: CLUSTER_KEYS.deniedShort,
  unread: CLUSTER_KEYS.unread,
  silent: CLUSTER_KEYS.silentPart,
};

interface TabEntry {
  id: ObjectTab;
  label: string;
  icon: PhxIconName;
}

const TABS: readonly TabEntry[] = [
  { id: 'overview', label: KEYS.tabOverview, icon: 'info' },
  { id: 'yaml', label: YAML_KEYS.tab, icon: 'file-code' },
  { id: 'events', label: KEYS.events, icon: 'list-checks' },
  { id: 'logs', label: KEYS.tabLogs, icon: 'history' },
];

function sameChoice(one: LogChoice | null, other: LogChoice | null): boolean {
  return (
    one?.pod === other?.pod &&
    one?.container === other?.container &&
    one?.previous === other?.previous
  );
}

@Component({
  selector: 'keel-kube-object',
  imports: [
    NgTemplateOutlet,
    KubeCommandComponent,
    KubeEventTableComponent,
    KubeLogsComponent,
    KubeObjectOverviewComponent,
    KubeUnavailableComponent,
    KubeYamlComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxEmptyComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
  ],
  providers: [
    {
      provide: YAML_TARGET,
      useFactory: () => objectYaml(objectPick(injectKeelViewContext().params)),
    },
    KubeYamlStore,
  ],
  host: { '(window:beforeunload)': 'holdUnload($event)' },
  template: `
    @if (page(); as page) {
      @if (page.refusal; as refusal) {
        <div class="page">
          <ng-container *ngTemplateOutlet="header" />
          @if (failed(); as error) {
            <phx-banner class="failed" status="danger" role="alert">{{
              describe(error)
            }}</phx-banner>
          }
          <phx-empty
            class="refusal"
            [attr.data-reason]="refusal.reason"
            [title]="refusal.title"
            [text]="refusal.text"
            [headingLevel]="2"
          >
            @if (refusal.command; as command) {
              <keel-kube-command
                class="apply-command"
                [text]="command"
                [label]="t(connect.apply)"
                [copyLabel]="t(connect.copyCommand)"
              />
            }
            @if (refusal.reason === 'outdated' && screens().has(rightsScreen)) {
              <button phxButton="primary" type="button" class="update-rights" (click)="rights()">
                {{ t(keys.updateRights) }}
              </button>
            }
            @if (
              (refusal.reason === 'secrets_off' || refusal.reason === 'outside') &&
              screens().has(editScreen)
            ) {
              <button phxButton="primary" type="button" class="edit-cluster" (click)="edit()">
                {{ t(keys.editCluster) }}
              </button>
            }
            @if (refusal.reason === 'silent') {
              <button phxButton="primary" type="button" class="retry" (click)="load()">
                {{ t(retry) }}
              </button>
            }
          </phx-empty>
        </div>
      } @else {
        <phx-tab-group [selectedIndex]="tabIndex()" (selectedIndexChange)="selectTab($event)">
          @for (entry of tabs(); track entry.id) {
            <phx-tab [label]="t(entry.label)" [icon]="entry.icon">
              @if (current() === entry.id) {
                <ng-container *ngTemplateOutlet="content" />
              }
            </phx-tab>
          }
        </phx-tab-group>
      }
    } @else {
      @if (reader.failure(); as error) {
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
      @if (page(); as page) {
        <phx-page-header [title]="page.name" leading="close" (leadingClick)="leave()">
          <span phxTitleSuffix class="place">{{ place() }}</span>
          @if (status(); as status) {
            <span phxActions class="ready" [attr.data-tone]="status.tone">{{ status.text }}</span>
          }
          @if (unmanaged(); as text) {
            <span phxActions class="age managed-missing">{{ text }}</span>
          }
          @if (age(); as age) {
            <span phxActions class="age">{{ age }}</span>
          }
          @if (tools() !== null || removable()) {
            <div phxToolbar class="buttons">
              @if (tools() === 'yaml') {
                @if (page.actions.edit.allowed) {
                  <button
                    phxButton="primary"
                    type="button"
                    icon="circle-check"
                    class="check-change"
                    [loading]="yaml.checking()"
                    [disabled]="!yaml.checkable()"
                    (click)="yaml.check()"
                  >
                    {{ t(yamlKeys.check) }}
                  </button>
                  <button
                    phxButton
                    type="button"
                    icon="undo-2"
                    class="discard"
                    [disabled]="!yaml.dirty() || yaml.applying()"
                    (click)="yaml.discard()"
                  >
                    {{ t(yamlKeys.discard) }}
                  </button>
                }
                <button
                  phxButton
                  type="button"
                  icon="copy"
                  class="copy-yaml"
                  [disabled]="yaml.opened() === null"
                  (click)="yaml.copy()"
                >
                  {{ t(yamlKeys.copy) }}
                </button>
              }
              @if (tools() === 'edit') {
                <button
                  phxButton="primary"
                  type="button"
                  icon="pencil"
                  class="edit-yaml"
                  (click)="show('yaml')"
                >
                  {{ t(yamlKeys.edit) }}
                </button>
              }
              @if (removable()) {
                <button
                  phxButton
                  type="button"
                  icon="trash-2"
                  class="delete"
                  [loading]="deleting()"
                  [disabled]="deleting()"
                  (click)="remove()"
                >
                  {{ t(deleteLabel) }}
                </button>
              }
            </div>
          }
        </phx-page-header>
        @if (kept(); as reason) {
          <phx-banner class="kept" status="warning" role="alert">{{ reason }}</phx-banner>
        }
      }
    </ng-template>

    <ng-template #content>
      @if (page(); as page) {
        <div class="page">
          <ng-container *ngTemplateOutlet="header" />

          @if (lost(); as refusal) {
            @if (refusal.reason === 'silent') {
              <phx-banner class="silent" status="warning" role="alert">
                {{ t(keys.silent) }}
                <button phxBannerActions phxButton type="button" class="retry" (click)="load()">
                  {{ t(retry) }}
                </button>
              </phx-banner>
            } @else {
              <phx-banner class="lost-object" status="warning" role="alert">
                <strong>{{ refusal.title }}</strong> {{ refusal.text }}
              </phx-banner>
            }
          }
          @if (reader.failure(); as error) {
            <phx-banner class="stale" status="warning">
              {{ t(keys.stale, { reason: describe(error) }) }}
              <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
                {{ t(retry) }}
              </button>
            </phx-banner>
          }
          @if (failed(); as error) {
            <phx-banner class="failed" status="danger" role="alert">{{
              describe(error)
            }}</phx-banner>
          }
          @if (managedText(); as text) {
            @if (current() !== 'yaml' || !page.actions.edit.allowed) {
              <phx-banner class="managed" status="warning">{{ text }}</phx-banner>
            }
          }

          @switch (current()) {
            @case ('overview') {
              @for (reason of actionNotes(); track reason) {
                <phx-banner class="no-actions" status="info">{{ t(reason) }}</phx-banner>
              }
              <keel-kube-object-overview
                [page]="page"
                [screens]="screens()"
                (opened)="open($event)"
              />
            }
            @case ('yaml') {
              @if (page.actions.yaml.allowed) {
                @if (page.actions.edit.reason; as reason) {
                  <phx-banner class="read-only" status="info">
                    {{ t(keys.readOnly, { reason: t(reason) }) }}
                  </phx-banner>
                }
                <keel-kube-yaml
                  [name]="page.name"
                  [manager]="manager()"
                  [locked]="!page.actions.edit.allowed"
                />
              } @else {
                @if (page.actions.yaml.reason; as reason) {
                  <phx-panel
                    ><p class="closed">{{ t(reason) }}</p></phx-panel
                  >
                }
              }
            }
            @case ('events') {
              <phx-panel>
                @if (eventsMissing(); as why) {
                  <keel-kube-unavailable [why]="why" />
                }
                @if (events().length) {
                  <keel-kube-event-table [rows]="events()" />
                } @else {
                  @if (!eventsMissing()) {
                    <p class="closed">{{ t(noEvents) }}</p>
                  }
                }
              </phx-panel>
            }
            @case ('logs') {
              @if (page.actions.logs.allowed) {
                <keel-kube-logs
                  [source]="logSource"
                  [pods]="logPods()"
                  [choice]="choice()"
                  (chosen)="choice.set($event)"
                  (interrupted)="refresh()"
                />
              } @else {
                @if (page.actions.logs.reason; as reason) {
                  <phx-panel
                    ><p class="closed">{{ t(reason) }}</p></phx-panel
                  >
                }
              }
            }
          }
        </div>
      }
    </ng-template>
  `,
  styleUrl: '../shared/page.css',
  styles: `
    phx-tab-group {
      flex: 0 0 auto;
    }
    phx-empty {
      overflow-wrap: anywhere;
    }
    strong {
      font-weight: 600;
    }
    .age {
      display: inline-flex;
      align-items: center;
      min-height: var(--phx-control-height);
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      white-space: nowrap;
    }
    .ready {
      white-space: normal;
      overflow-wrap: anywhere;
    }
    .closed {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    @media (max-width: 640px) {
      phx-page-header ::ng-deep .heading {
        flex-wrap: wrap;
      }
      .place {
        flex-basis: 100%;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly runner = inject(KeelActionRunner);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly confirms = inject(PhxConfirmService);
  private readonly pick = objectPick(injectKeelViewContext().params);
  private readonly group = viewChild(PhxTabGroupComponent);
  protected readonly yaml = inject(KubeYamlStore);

  protected readonly reader = new Reader<ObjectPage>(() =>
    this.client.call<ObjectPage>(OBJECT_GET, this.pick),
  );
  readonly page = linkedSignal<ObjectPage | null, ObjectPage | null>({
    source: () => this.reader.data(),
    computation: (next, previous) => {
      const held = previous?.value ?? null;
      if (held === null || held.refusal !== null || (next !== null && next.refusal === null)) {
        return next;
      }
      return next?.refusal?.reason === 'silent' || this.unsaved() ? held : next;
    },
  });
  readonly tab = signal<string>(this.route.snapshot.fragment ?? 'overview');
  private readonly functions = signal<ReadonlyMap<string, Descriptor>>(new Map());
  readonly screens = computed<ReadonlySet<string>>(() => new Set(this.functions().keys()));
  readonly failed = signal<CallError | null>(null);
  readonly deleting = signal(false);
  readonly kept = signal<string | null>(null);
  private gone = false;
  private asked = false;

  protected readonly keys = OBJECT_KEYS;
  protected readonly yamlKeys = YAML_KEYS;
  protected readonly connect = CONNECT_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly deleteLabel = 'kube.object.action.delete';
  protected readonly noEvents = KEYS.noEvents;
  protected readonly rightsScreen = CLUSTER_RIGHTS;
  protected readonly editScreen = CLUSTER_EDIT;
  protected readonly logSource = podLog(this.pick.id);

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly tabs = computed(() =>
    this.page()?.actions.logs.reason === KIND_REASON
      ? TABS.filter((entry) => entry.id !== 'logs')
      : TABS,
  );
  protected readonly current = computed<ObjectTab>(
    () => this.tabs().find((entry) => entry.id === this.tab())?.id ?? 'overview',
  );
  protected readonly tabIndex = computed(() =>
    this.tabs().findIndex((entry) => entry.id === this.current()),
  );
  protected readonly lost = computed(() => {
    const next = this.reader.data();
    return this.page()?.refusal === null ? (next?.refusal ?? null) : null;
  });
  protected readonly place = computed(() => {
    const page = this.page();
    return page === null
      ? ''
      : [page.cluster.name, page.namespace, page.kind].filter((part) => !!part).join(' · ');
  });
  protected readonly status = computed(() => {
    const page = this.page();
    const status = page?.status;
    const unread = page === null ? null : missingPart(page, 'status');
    if (unread !== null) {
      return { tone: 'neutral', text: this.labelled(KEYS.state, unread) };
    }
    if (!status) {
      return page?.kind === 'Pod' && page.refusal === null ? { tone: 'neutral', text: '—' } : null;
    }
    const word = this.i18n.t(`kube.pod.status.${status.key}`);
    return { tone: status.tone, text: status.text ? `${word}: ${status.text}` : word };
  });
  protected readonly unmanaged = computed(() => {
    const page = this.page();
    const unread = page === null ? null : missingPart(page, 'managed');
    return unread === null ? null : this.labelled('kube.workload.column.manager', unread);
  });
  protected readonly age = computed(() => {
    const createdAt = this.page()?.createdAt;
    return createdAt ? ageText(createdAt, Date.now(), this.translate) : null;
  });
  protected readonly manager = computed<YamlManager | null>(() => {
    const managed = this.page()?.managed;
    return managed ? { tool: managed.by, path: null } : null;
  });
  protected readonly managedText = computed(() => {
    const page = this.page();
    if (!page?.managed) {
      return null;
    }
    const manager = this.i18n.t(`kube.workload.manager.${page.managed.by}`);
    const title = this.i18n.t(KEYS.manages, { manager, name: page.name });
    return `${title} ${this.i18n.t(KEYS.undoes)}`;
  });
  protected readonly actionNotes = computed(() => {
    const actions = this.page()?.actions;
    const reasons = [actions?.edit.reason, actions?.delete.reason].filter(
      (reason): reason is string => !!reason && reason !== KIND_REASON,
    );
    return [...new Set(reasons)];
  });
  protected readonly tools = computed<'yaml' | 'edit' | null>(() => {
    const page = this.page();
    if (page === null || page.refusal !== null) {
      return null;
    }
    if (this.current() === 'yaml') {
      return page.actions.yaml.allowed ? 'yaml' : null;
    }
    return page.actions.edit.allowed ? 'edit' : null;
  });
  protected readonly removable = computed(() => {
    const page = this.page();
    return (
      page !== null &&
      page.refusal === null &&
      page.actions.delete.allowed &&
      this.functions().has(OBJECT_DELETE)
    );
  });
  protected readonly events = computed(() => {
    const page = this.page();
    return page === null ? [] : eventRows(page, this.dates, this.translate);
  });
  protected readonly eventsMissing = computed(() => {
    const page = this.page();
    return page === null ? null : missingPart(page, 'events');
  });
  protected readonly logPods = computed<LogPod[]>(() => {
    const page = this.page();
    return page === null || page.containers.length === 0
      ? []
      : [{ name: page.name, containers: page.containers }];
  });
  readonly choice = linkedSignal<readonly LogPod[], LogChoice | null>({
    source: () => this.logPods(),
    computation: (pods, previous) => {
      const held = previous?.value ?? null;
      const pod = pods[0];
      if (held !== null && (!pod || pod.containers.some(({ name }) => name === held.container))) {
        return held;
      }
      const container = pod === undefined ? undefined : mainContainer(pod);
      return container === undefined
        ? null
        : { pod: pod.name, container: container.name, previous: false };
    },
    equal: sameChoice,
  });

  constructor() {
    const moved = elsewhere(this.pick);
    if (moved !== null) {
      this.move(moved);
      return;
    }
    effect(() => {
      if (this.deleting() && this.confirms.confirms().length > 0) {
        this.asked = true;
      }
    });
    this.load();
    this.yaml.sent.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    invalidations(inject(KeelEvents).dataInvalidate$, () => OBJECT_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.reader.close();
    });
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
    this.yaml.reread();
  }

  refresh(): void {
    this.reader.refresh();
    this.yaml.reread();
  }

  async selectTab(index: number): Promise<void> {
    const next = this.tabs()[index]?.id ?? 'overview';
    if (next === this.current()) {
      return;
    }
    if (this.current() === 'yaml' && !this.yaml.applying()) {
      if (this.unsaved()) {
        this.group()?.selectedIndex.set(this.tabIndex());
        if (!(await this.yaml.mayLeave())) {
          return;
        }
      }
      this.yaml.forget();
    }
    this.show(next);
  }

  show(tab: ObjectTab): void {
    this.tab.set(tab);
    void this.router.navigate([], {
      relativeTo: this.route,
      fragment: tab === 'overview' ? undefined : tab,
      queryParamsHandling: 'preserve',
      replaceUrl: true,
    });
  }

  async remove(): Promise<void> {
    const page = this.page();
    const descriptor = this.functions().get(OBJECT_DELETE);
    if (page === null || descriptor === undefined || this.deleting()) {
      return;
    }
    this.asked = false;
    this.deleting.set(true);
    this.kept.set(null);
    try {
      const outcome = await this.runner.run<Deleted>({
        descriptor: { ...descriptor, result: {} },
        action: DELETE_ACTION,
        rows: [{ [keyOf(descriptor)]: page.id }],
      });
      if (outcome === null || this.gone) {
        return;
      }
      const result = outcome.ok ? outcome.data.results[0] : undefined;
      if (result?.outcome === 'deleted' || result?.outcome === 'gone') {
        this.depart(page);
        return;
      }
      const broken = outcome.ok
        ? result?.outcome === 'lost'
        : this.asked && BROKEN_KEYS.includes(outcome.error.key);
      this.kept.set(broken ? this.t(LOST_ERROR) : (result?.reason ?? null));
      this.load();
    } finally {
      this.deleting.set(false);
    }
  }

  open(target: Opening): void {
    void this.navigation.screen(target);
  }

  rights(): void {
    const cluster = this.page()?.cluster.id ?? '';
    void this.navigation.screen({ screen: CLUSTER_RIGHTS, params: { cluster } });
  }

  edit(): void {
    const id = this.page()?.cluster.id ?? '';
    void this.navigation.screen({ screen: CLUSTER_EDIT, params: { id } });
  }

  unsaved(): boolean {
    return this.yaml.dirty();
  }

  async leave(): Promise<void> {
    if (!this.unsaved() || (await this.yaml.mayLeave())) {
      this.navigation.leave();
    }
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private depart(page: ObjectPage): void {
    this.reader.close();
    this.yaml.forget();
    if (this.workspace === null || this.workspace.canLeave()) {
      this.navigation.leave();
    } else {
      const params = { cluster: page.cluster.id };
      void this.navigation.screen({ screen: listOf(page.object), params });
    }
  }

  private move(target: Opening): void {
    const url = this.navigation.url(target);
    void this.router.navigateByUrl(this.workspace?.address?.(url) ?? url, { replaceUrl: true });
  }

  private labelled(label: string, missing: Missing): string {
    return `${this.i18n.t(label)}: ${this.i18n.t(SHORT_PARTS[missing])}`;
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.functions.set(new Map(listed.map((entry) => [entry.name, entry])));
    } catch (error: unknown) {
      this.failed.set(callErrorOf(error));
    }
  }
}
