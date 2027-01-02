import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
  keyedOptions,
} from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import {
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
  keelPagePath,
} from '@globalart/keel/renderer';
import type { CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxErrorComponent,
  PhxIconButtonComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { Subject, firstValueFrom, fromEvent, interval, startWith, switchMap } from 'rxjs';
import { CREATE, CREATE_KEYS } from '../object-create/create';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { EVENT_MASKS, callErrorOf } from '../shared/call';
import { KubeCardComponent } from '../shared/card.component';
import { KubeEventTableComponent, eventKind, type EventRow } from '../shared/event-table.component';
import { Reader } from '../shared/reader';
import { elsewhereText, overviewParams, shownText } from '../shared/showing';
import { moment } from '../shared/time';
import { WORKLOAD_GET } from '../workload/workload';
import { KubeAccessComponent } from './access.component';
import {
  CLUSTER_ACCESS,
  CLUSTER_DELETE,
  CLUSTER_EDIT,
  CLUSTER_LIST,
  CLUSTER_LOAD,
  CLUSTER_OVERVIEW,
  CLUSTER_RECHECK,
  EVENT_LIST,
  KEYS,
  LOAD_EVERY_MS,
  NODE_LIST,
  type ClusterLoad,
  type ClusterPage,
  type LoadPeriod,
  type Missing,
} from './cluster';
import { KubeFactsComponent } from './facts.component';
import { address, eventLine, lack, missing, readsText, statusOf } from './format';
import { KubeLoadComponent } from './load.component';
import { KubeNodesComponent } from './nodes.component';
import { KubeProblemsComponent } from './problems.component';
import { KubeUnavailableComponent } from './unavailable.component';

type Acting = 'recheck' | 'disconnect';

@Component({
  selector: 'keel-kube-cluster',
  imports: [
    KubeAccessComponent,
    KubeCardComponent,
    KubeEventTableComponent,
    KubeFactsComponent,
    KubeLoadComponent,
    KubeNodesComponent,
    KubeProblemsComponent,
    KubeUnavailableComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxErrorComponent,
    PhxIconButtonComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (page(); as page) {
      <div class="page">
        <phx-page-header compact [title]="page.name" [prefix]="path()">
          <span phxTitleSuffix class="place">{{ subtitle() }}</span>
          <span phxActions class="ready" [attr.data-tone]="status()?.tone">
            {{ status()?.text }}
          </span>
          @if (editable() || creatable() || recheckable() || removal()) {
            <div phxToolbar class="buttons" [class.roomy]="compact()">
              @if (editable()) {
                <button
                  phxButton="primary"
                  type="button"
                  icon="pencil"
                  class="edit"
                  (click)="edit()"
                >
                  {{ t(keys.edit) }}
                </button>
              }
              @if (creatable()) {
                <button
                  phxButton
                  type="button"
                  icon="plus"
                  class="create-yaml"
                  (click)="createObjects()"
                >
                  {{ t(createKeys.title) }}
                </button>
              }
              @if (recheckable()) {
                <button
                  phxButton
                  type="button"
                  icon="refresh-cw"
                  class="recheck"
                  [loading]="acting() === 'recheck'"
                  [disabled]="acting() !== null"
                  (click)="recheck()"
                >
                  {{ t(keys.recheck) }}
                </button>
              }
              @if (removal()) {
                <button
                  phxButton
                  type="button"
                  icon="unlink"
                  class="disconnect"
                  [loading]="acting() === 'disconnect'"
                  [disabled]="acting() !== null"
                  (click)="disconnect()"
                >
                  {{ disconnectLabel() }}
                </button>
              }
            </div>
          }
          @if (compact()) {
            <div phxToolbar class="buttons tight">
              <button phxButton="primary" type="button" icon="pencil" class="edit" (click)="edit()">
                {{ t(keys.edit) }}
              </button>
              <button
                #more
                phxIconButton="tonal"
                type="button"
                icon="chevron-down"
                class="more-actions"
                [label]="t(keys.more)"
                [title]="t(keys.more)"
                [loading]="acting() !== null"
                [phxDropdownTrigger]="menu"
              ></button>
              <phx-dropdown #menu [anchor]="more" menu mobileSheet [label]="t(keys.more)">
                @if (creatable()) {
                  <phx-dropdown-item icon="plus" (select)="menu.select(); createObjects()">
                    {{ t(createKeys.title) }}
                  </phx-dropdown-item>
                }
                @if (recheckable()) {
                  <phx-dropdown-item icon="refresh-cw" (select)="menu.select(); recheck()">
                    {{ t(keys.recheck) }}
                  </phx-dropdown-item>
                }
                @if (removal()) {
                  <phx-dropdown-item icon="unlink" (select)="menu.select(); disconnect()">
                    {{ disconnectLabel() }}
                  </phx-dropdown-item>
                }
              </phx-dropdown>
            </div>
          }
        </phx-page-header>

        @if (trouble(); as text) {
          <phx-banner class="silent" status="warning">{{ text }}</phx-banner>
        }
        @if (reader.failure(); as error) {
          <phx-banner class="stale" status="warning">
            {{ staleText(error) }}
            <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
              {{ t(retry) }}
            </button>
          </phx-banner>
        }
        @if (failed(); as error) {
          <phx-banner class="failed" status="danger" role="alert">{{ describe(error) }}</phx-banner>
        }

        @if (reads(); as line) {
          <p class="note reads">
            <span>{{ line }}</span>
            @if (editable()) {
              <button type="button" class="link change-reads" (click)="edit()">
                {{ t(keys.changeReads) }}
              </button>
            }
          </p>
        }

        <div class="board">
          <div class="columns">
            <div class="column">
              <keel-kube-card class="problems" [heading]="t(keys.problems)" [note]="narrowed()">
                <keel-kube-problems
                  [problems]="page.problems"
                  [silent]="!!page.silent"
                  [elsewhere]="page.elsewhere"
                  [linked]="can(workloadGet)"
                  (opened)="openWorkload($event)"
                />
                @if (elsewhere(); as text) {
                  <p class="note elsewhere">{{ text }}</p>
                }
              </keel-kube-card>
              <keel-kube-card class="load" [heading]="t(keys.load)">
                <keel-kube-load
                  [period]="period()"
                  [load]="loads.data()"
                  [failure]="loads.failure()"
                  [metrics]="page.metrics"
                  [missing]="metricsMissing()"
                  [access]="can(accessForm)"
                  (picked)="pick($event)"
                  (retried)="loads.load()"
                  (accessOpened)="openAccess()"
                />
              </keel-kube-card>
              <keel-kube-card class="nodes" [heading]="t(keys.nodes)">
                @if (nodesMissing(); as why) {
                  <keel-kube-unavailable
                    [why]="why"
                    [access]="can(accessForm)"
                    (opened)="openAccess()"
                  />
                } @else {
                  @if (page.nodes; as nodes) {
                    <keel-kube-nodes
                      [nodes]="nodes"
                      [numbers]="page.metrics !== 'absent'"
                      [open]="can(nodeList)"
                      (opened)="openList(nodeList)"
                    />
                    @if (page.metrics === 'absent') {
                      <p class="note no-metrics">{{ t(keys.noNodeMetrics) }}</p>
                    } @else {
                      @if (metricsMissing(); as why) {
                        <keel-kube-unavailable
                          [why]="why"
                          [access]="can(accessForm)"
                          (opened)="openAccess()"
                        />
                      }
                    }
                  }
                }
              </keel-kube-card>
            </div>
            <div class="column">
              <keel-kube-card class="facts-card" [heading]="t(keys.cluster)">
                <keel-kube-facts
                  [page]="page"
                  [access]="can(accessForm)"
                  (accessOpened)="openAccess()"
                />
              </keel-kube-card>
              <keel-kube-card class="may" [heading]="t(keys.may)">
                <keel-kube-access
                  [account]="page.account"
                  [change]="can(accessForm)"
                  [rights]="can(rightsScreen)"
                  (accessOpened)="openAccess()"
                  (rightsOpened)="openList(rightsScreen)"
                />
              </keel-kube-card>
              <keel-kube-card class="events" [heading]="t(keys.events)" [note]="narrowed()">
                @if (eventsMissing(); as why) {
                  <keel-kube-unavailable
                    [why]="why"
                    [access]="can(accessForm)"
                    (opened)="openAccess()"
                  />
                } @else {
                  @if (events().length) {
                    <keel-kube-event-table [rows]="events()" />
                  } @else {
                    <p class="note">{{ t(keys.noEvents) }}</p>
                  }
                  @if (can(eventList)) {
                    <button type="button" class="link open-events" (click)="openList(eventList)">
                      {{ t(keys.openEvents) }}
                    </button>
                  }
                }
              </keel-kube-card>
            </div>
          </div>
        </div>
      </div>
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
  `,
  styleUrls: ['../shared/page.css', '../shared/columns.css'],
  styles: `
    .board {
      container-type: inline-size;
    }
    .note {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .link {
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      cursor: pointer;
      background: none;
      border: 0;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .open-events {
      align-self: flex-start;
    }
    .reads {
      display: flex;
      flex-wrap: wrap;
      gap: 4px 12px;
      font: var(--phx-text-14);
    }
    .buttons.tight {
      display: none;
    }
    @media (max-width: 640px) {
      phx-page-header ::ng-deep .heading {
        flex-wrap: wrap;
      }
      .place {
        flex-basis: 100%;
      }
      .buttons.roomy {
        display: none;
      }
      .buttons.tight {
        display: flex;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeClusterComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  protected readonly path = keelPagePath(() => CLUSTER_OVERVIEW);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly runner = inject(KeelActionRunner);
  private readonly document = inject(DOCUMENT);
  private readonly params = overviewParams(injectKeelViewContext().params);
  private readonly id = this.params.cluster;

  private gone = false;
  private missed = false;
  private readonly paced = new Subject<LoadPeriod>();

  readonly period = signal<LoadPeriod>('day');
  readonly acting = signal<Acting | null>(null);
  readonly failed = signal<CallError | null>(null);
  private readonly functions = signal<ReadonlyMap<string, Descriptor>>(new Map());

  protected readonly reader = new Reader<ClusterPage>(() =>
    this.client.call<ClusterPage>(CLUSTER_OVERVIEW, this.params),
  );
  protected readonly loads = new Reader<ClusterLoad>(() =>
    this.client.call<ClusterLoad>(CLUSTER_LOAD, { cluster: this.id, period: this.period() }),
  );
  readonly page = this.reader.data.asReadonly();

  protected readonly keys = KEYS;
  protected readonly createKeys = CREATE_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly workloadGet = WORKLOAD_GET;
  protected readonly accessForm = CLUSTER_ACCESS;
  protected readonly rightsScreen = CLUSTER_RIGHTS;
  protected readonly nodeList = NODE_LIST;
  protected readonly eventList = EVENT_LIST;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly editable = computed(() => this.functions().has(CLUSTER_EDIT));
  protected readonly recheckable = computed(() => this.functions().has(CLUSTER_RECHECK));
  protected readonly removal = computed(() => {
    const functions = this.functions();
    const descriptor = functions.get(CLUSTER_LIST);
    const action = descriptor?.ui?.actions?.find((entry) => entry.function === CLUSTER_DELETE);
    return descriptor && action && functions.has(CLUSTER_DELETE) ? { descriptor, action } : null;
  });
  protected readonly creatable = computed(() => this.functions().has(CREATE));
  protected readonly compact = computed(
    () => this.editable() && (this.creatable() || this.recheckable() || this.removal() !== null),
  );
  protected readonly disconnectLabel = computed(() => {
    const removal = this.removal();
    return removal === null ? '' : this.runner.label(removal);
  });
  protected readonly status = computed(() => {
    const page = this.page();
    return page === null ? null : statusOf(page, this.translate);
  });
  protected readonly subtitle = computed(() => {
    const page = this.page();
    if (page === null) {
      return '';
    }
    const at = address(page.server);
    return page.version ? `Kubernetes ${page.version} · ${at}` : at;
  });
  protected readonly reads = computed(() => {
    const page = this.page();
    return page === null ? null : readsText(page, this.translate);
  });
  protected readonly trouble = computed(() => {
    const page = this.page();
    if (page === null) {
      return null;
    }
    const broken = page.state !== 'connected' && page.state !== 'new';
    const reason = page.silent || (broken ? page.error : null);
    if (!reason) {
      return null;
    }
    const params = { reason: this.i18n.t(reason) };
    return page.seenAt
      ? this.i18n.t(KEYS.silent, { ...params, time: moment(page.seenAt, this.dates) })
      : this.i18n.t(KEYS.neverSeen, params);
  });
  protected readonly narrowed = computed(() => {
    const page = this.page();
    return page === null ? null : shownText(page.namespaces, this.translate);
  });
  protected readonly elsewhere = computed(() =>
    elsewhereText(this.page()?.elsewhere ?? 0, this.translate),
  );
  protected readonly metricsMissing = computed(() => {
    const page = this.page();
    const why = page === null ? null : missing(page, 'metrics');
    return why === 'silent' ? null : why;
  });
  protected readonly nodesMissing = computed<Missing | null>(() => {
    const page = this.page();
    if (page === null) {
      return null;
    }
    return missing(page, 'nodes') ?? (page.nodes === null ? lack(page) : null);
  });
  protected readonly events = computed<EventRow[]>(() =>
    (this.page()?.events ?? []).map((event) => ({
      ...eventKind(event.warning, this.translate),
      when: moment(event.at, this.dates),
      what: eventLine(event, this.translate),
    })),
  );
  protected readonly eventsMissing = computed<Missing | null>(() => {
    const page = this.page();
    return page === null ? null : missing(page, 'events');
  });

  constructor() {
    this.load();
    invalidations(inject(KeelEvents).dataInvalidate$, () => EVENT_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    inject(KEEL_WORKSPACE, { optional: true })
      ?.refreshes.pipe(takeUntilDestroyed())
      .subscribe(() => this.load());
    this.paced
      .pipe(
        startWith(this.period()),
        switchMap((period) => interval(LOAD_EVERY_MS[period])),
        takeUntilDestroyed(),
      )
      .subscribe(() => this.poll());
    fromEvent(this.document, 'visibilitychange')
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        if (this.missed) {
          this.poll();
        }
      });
    inject(DestroyRef).onDestroy(() => this.stop());
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
    this.loads.load();
  }

  pick(period: LoadPeriod): void {
    this.period.set(period);
    this.missed = false;
    this.paced.next(period);
    this.loads.restart();
  }

  async recheck(): Promise<void> {
    if (this.acting() !== null) {
      return;
    }
    this.acting.set('recheck');
    this.failed.set(null);
    try {
      const callee = this.functions().get(CLUSTER_RECHECK) ?? null;
      const envelope = await firstValueFrom(
        this.client.call(
          CLUSTER_RECHECK,
          { id: this.id },
          keyedOptions(callee, newIdempotencyKey()),
        ),
      ).catch((error: unknown): Envelope => ({ ok: false, error: callErrorOf(error) }));
      if (!envelope.ok) {
        this.failed.set(envelope.error);
      }
      this.load();
    } finally {
      this.acting.set(null);
    }
  }

  async disconnect(): Promise<void> {
    const removal = this.removal();
    const page = this.page();
    if (removal === null || page === null || this.acting() !== null) {
      return;
    }
    this.acting.set('disconnect');
    this.failed.set(null);
    try {
      const outcome = await this.runner.run({
        ...removal,
        rows: [{ id: this.id, name: page.name }],
      });
      if (outcome?.ok && !this.gone) {
        this.stop();
        await this.navigation.screen({ screen: CLUSTER_LIST, params: {} });
      }
    } finally {
      this.acting.set(null);
    }
  }

  edit(): void {
    void this.navigation.screen({ screen: CLUSTER_EDIT, params: { id: this.id } });
  }

  openAccess(): void {
    void this.navigation.screen({ screen: CLUSTER_ACCESS, params: { id: this.id } });
  }

  createObjects(): void {
    void this.navigation.screen({ screen: CREATE, params: { ...this.params } });
  }

  openWorkload(id: string): void {
    void this.navigation.screen({ screen: WORKLOAD_GET, params: { id } });
  }

  openList(screen: string): void {
    void this.navigation.screen({ screen, params: { cluster: this.id } });
  }

  protected can(func: string): boolean {
    return this.functions().has(func);
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected staleText(error: CallError): string {
    const seenAt = this.page()?.seenAt;
    return this.i18n.t(KEYS.stale, {
      reason: this.describe(error),
      time: seenAt ? moment(seenAt, this.dates) : '—',
    });
  }

  private poll(): void {
    this.missed = this.document.visibilityState !== 'visible';
    if (!this.missed) {
      this.loads.refresh();
    }
  }

  private refresh(): void {
    this.reader.refresh();
    this.loads.refresh();
  }

  private stop(): void {
    this.gone = true;
    this.reader.close();
    this.loads.close();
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
