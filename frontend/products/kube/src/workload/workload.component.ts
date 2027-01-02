import { DOCUMENT, NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  linkedSignal,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl } from '@angular/forms';
import { ActivatedRoute, Router } from '@angular/router';
import { KeelClient, KeelDates, KeelEvents, KeelI18n } from '@globalart/keel/client';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
} from '@globalart/keel/renderer';
import type { CallError, Envelope } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxChipComponent,
  PhxConfirmService,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  type PhxTabGroupAppearance,
  PhxToastService,
  PhxToolbarButtonComponent,
  PhxToolbarComponent,
  PhxTooltipDirective,
  type PhxConfirmOptions,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import { firstValueFrom, interval } from 'rxjs';
import { mainContainer, moment, previousVersion, readiness, versionText } from './format';
import { injectAside, injectAsideAbout } from '../shared/aside';
import { chipColor, managerBadge } from '../shared/chip';
import { injectTabName } from '../shared/tab-name';
import { KubeLogsComponent } from './logs.component';
import { KubeOverviewComponent } from './overview.component';
import { KubePodsComponent } from './pods.component';
import { KubeVersionsComponent } from './versions.component';
import { YAML_KEYS } from './yaml';
import { KubeYamlComponent } from './yaml.component';
import { KubeYamlStore } from './yaml.store';
import {
  EVENT_MASKS,
  FORBIDDEN_REASON,
  KEYS,
  LOST_ERROR,
  MANAGED_ERROR,
  NAMESPACE_REASON,
  POLL_MS,
  UNAUTHORIZED_REASON,
  WORKLOAD_GET,
  WORKLOAD_POD_DELETE,
  WORKLOAD_RESTART,
  WORKLOAD_ROLLBACK,
  WORKLOAD_SCALE,
  callErrorOf,
  workloadLog,
  type LogChoice,
  type ManagerView,
  type PodView,
  type VersionView,
  type WorkloadDone,
  type WorkloadPage,
} from './workload';

export type WorkloadTab = 'overview' | 'pods' | 'logs' | 'yaml' | 'versions';

type Acting = 'restart' | 'scale' | 'delete_pod' | 'rollback';

type Outcome = { kind: 'lost' } | { kind: 'failed'; error: CallError };

interface Request {
  acting: Acting;
  func: string;
  params: Record<string, unknown>;
  confirm: PhxConfirmOptions | null;
}

interface TabEntry {
  id: WorkloadTab;
  label: string;
  icon: PhxIconName;
}

const TABS: readonly TabEntry[] = [
  { id: 'overview', label: KEYS.tabOverview, icon: 'info' },
  { id: 'pods', label: KEYS.tabPods, icon: 'circle-dot' },
  { id: 'logs', label: KEYS.tabLogs, icon: 'history' },
  { id: 'yaml', label: YAML_KEYS.tab, icon: 'file-code' },
  { id: 'versions', label: KEYS.tabVersions, icon: 'list-checks' },
];

function tabNamed(name: string | null): WorkloadTab {
  return TABS.find((entry) => entry.id === name)?.id ?? 'overview';
}

const REFUSALS: readonly string[] = [NAMESPACE_REASON, FORBIDDEN_REASON, UNAUTHORIZED_REASON];
const WITHDRAWN: readonly string[] = ['forbidden', 'not_found'];
const FINITE_KINDS: readonly string[] = ['Job', 'CronJob'];

function sameChoice(one: LogChoice | null, other: LogChoice | null): boolean {
  return (
    one?.pod === other?.pod &&
    one?.container === other?.container &&
    one?.previous === other?.previous
  );
}

function stillThere(pods: readonly PodView[], held: LogChoice): boolean {
  return held.pod === null
    ? pods.some((pod) => pod.containers.some((container) => container.name === held.container))
    : pods.some((pod) => pod.name === held.pod);
}

@Component({
  selector: 'keel-kube-workload',
  imports: [
    NgTemplateOutlet,
    KubeLogsComponent,
    KubeOverviewComponent,
    KubePodsComponent,
    KubeVersionsComponent,
    KubeYamlComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxChipComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
    PhxToolbarButtonComponent,
    PhxToolbarComponent,
    PhxTooltipDirective,
  ],
  providers: [KubeYamlStore],
  host: {
    '[class.beside]': 'aside !== null',
    '(window:beforeunload)': 'holdUnload($event)',
  },
  template: `
    @if (page()) {
      <ng-container *ngTemplateOutlet="header" />
      <phx-tab-group
        [appearance]="appearance"
        [selectedIndex]="tabIndex()"
        (selectedIndexChange)="selectTab($event)"
      >
        @for (entry of tabs(); track entry.id) {
          <phx-tab
            [label]="t(entry.label)"
            [icon]="aside === null ? entry.icon : null"
            [badge]="badge(entry.id)"
          >
            @if (tab() === entry.id) {
              <ng-container *ngTemplateOutlet="content" />
            }
          </phx-tab>
        }
      </phx-tab-group>
    } @else {
      @if (failure(); as error) {
        @if (error.code === 'not_found') {
          <phx-not-found [title]="describe(error)" [actionLabel]="null" />
        } @else {
          <phx-panel [plain]="aside !== null">
            <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="load()" />
          </phx-panel>
        }
      } @else {
        <phx-panel [plain]="aside !== null">
          <div class="loading"><phx-loader [size]="24" /></div>
        </phx-panel>
      }
    }

    <ng-template #header>
      @if (page(); as page) {
        <phx-page-header
          [compact]="aside === null"
          [plain]="aside !== null"
          [title]="page.name"
          [leading]="aside === null ? 'close' : null"
          [tabbed]="tabbed"
          (leadingClick)="leave()"
        >
          @if (readiness(); as state) {
            <phx-chip
              phxTitleSuffix
              rounded
              dot
              class="ready"
              [color]="chipColor(state.tone)"
              [attr.data-tone]="state.tone"
            >
              {{ state.text }}
            </phx-chip>
          }
          @if (managedBy(); as managedBy) {
            <phx-chip
              phxTitleSuffix
              rounded
              icon="git-branch"
              class="manager"
              tabindex="0"
              [phxTooltip]="managedBy.title"
            >
              {{ managedBy.name }}
            </phx-chip>
          }
          @if (aside === null) {
            <span phxTitleSuffix class="place">
              {{ page.cluster }} · {{ page.namespace }} ·
              {{ t('kube.workload.kind.' + page.kind) }}
            </span>
          }
          @if (tab() !== 'yaml' && (restartable() || editable() || returnTo())) {
            <phx-toolbar phxToolbar>
              @if (restartable()) {
                <button
                  phxToolbarButton
                  primary
                  icon="rotate-cw"
                  class="restart"
                  [loading]="acting() === 'restart'"
                  [disabled]="busy() || !page.live"
                  (click)="restart()"
                >
                  {{ t(keys.restart) }}
                </button>
              }
              @if (editable()) {
                <button
                  phxToolbarButton
                  icon="pencil"
                  class="edit-yaml"
                  [disabled]="!page.live"
                  (click)="edit()"
                >
                  {{ t(yamlKeys.edit) }}
                </button>
              }
              @if (returnTo(); as version) {
                <button
                  phxToolbarButton
                  icon="undo-2"
                  class="go-back"
                  [loading]="acting() === 'rollback'"
                  [disabled]="busy() || !page.live"
                  (click)="goBack(version)"
                >
                  {{ t(keys.back) }}
                </button>
              }
            </phx-toolbar>
          }
          @if (tab() === 'yaml') {
            <phx-toolbar phxToolbar>
              <button
                phxToolbarButton
                primary
                icon="circle-check"
                class="check-change"
                [loading]="yaml.checking()"
                [disabled]="!yaml.checkable()"
                (click)="yaml.check()"
              >
                {{ t(yamlKeys.check) }}
              </button>
              <button
                phxToolbarButton
                icon="undo-2"
                class="discard"
                [disabled]="!yaml.dirty() || yaml.applying()"
                (click)="yaml.discard()"
              >
                {{ t(yamlKeys.discard) }}
              </button>
              <button
                phxToolbarButton
                icon="copy"
                class="copy-yaml"
                [disabled]="yaml.opened() === null"
                (click)="yaml.copy()"
              >
                {{ t(yamlKeys.copy) }}
              </button>
            </phx-toolbar>
          }
        </phx-page-header>
      }
    </ng-template>

    <ng-template #content>
      @if (page(); as page) {
        <div class="page">
          @if (page.actionsReason; as reason) {
            <phx-banner class="no-actions" status="info">{{ t(reason) }}</phx-banner>
          }
          @if (!page.live && page.reason) {
            <phx-banner class="silent" status="warning">{{ silentText() }}</phx-banner>
          }
          @if (failure(); as error) {
            <phx-banner class="stale" status="warning">
              {{ staleText(error) }}
              <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
                {{ t(retry) }}
              </button>
            </phx-banner>
          }
          @if (notice(); as outcome) {
            @if (outcome.kind === 'lost') {
              <phx-banner class="lost" status="warning" role="alert">
                {{ t(lostKey) }}
              </phx-banner>
            } @else {
              <phx-banner class="failed" status="danger" role="alert">
                {{ describe(outcome.error) }}
              </phx-banner>
            }
          }
          @if (page.manager === null && page.managerReason) {
            <phx-banner class="partial" status="info">{{ t(page.managerReason) }}</phx-banner>
          }

          @switch (tab()) {
            @case ('overview') {
              <keel-kube-overview
                [page]="page"
                [replicas]="replicas"
                [scaling]="acting() === 'scale'"
                [busy]="busy()"
                (logsOpened)="openLogs($event)"
                (podOpened)="openPod($event)"
                (allPods)="show('pods')"
                (scaled)="scale()"
              />
            }
            @case ('pods') {
              <phx-panel [plain]="aside !== null">
                @if (page.podsReason ?? (page.live ? null : page.reason); as reason) {
                  <p class="note">{{ unread(reason) }}</p>
                } @else {
                  <keel-kube-pods
                    [pods]="page.pods"
                    [resources]="page.resources"
                    [withUsage]="page.usageReason === null"
                    [removable]="page.actions.includes('delete_pod')"
                    [busy]="busy()"
                    (opened)="openPod($event)"
                    (removed)="deletePod($event)"
                  />
                  @if (page.usageReason; as reason) {
                    <p class="note">{{ t(keys.memory) }}: {{ unread(reason) }}</p>
                  }
                  @if (page.podsTotal > page.pods.length) {
                    <p class="note">
                      {{ t(keys.podsShown, { shown: page.pods.length, total: page.podsTotal }) }}
                    </p>
                  }
                }
              </phx-panel>
            }
            @case ('logs') {
              <keel-kube-logs
                [source]="logSource()"
                [pods]="page.pods"
                [choice]="choice()"
                [reason]="page.podsReason ?? page.reason"
                [name]="page.name"
                [total]="page.podsTotal"
                [finite]="finite()"
                [blocked]="blocked()"
                (chosen)="choice.set($event)"
                (interrupted)="refresh()"
              />
            }
            @case ('yaml') {
              <keel-kube-yaml [name]="page.name" [manager]="page.manager" />
            }
            @case ('versions') {
              <phx-panel [plain]="aside !== null">
                @if (page.versionsReason ?? (page.live ? null : page.reason); as reason) {
                  <p class="note">{{ unread(reason) }}</p>
                } @else {
                  <keel-kube-versions
                    [versions]="page.versions"
                    [returnable]="page.actions.includes('rollback')"
                    [busy]="busy()"
                    (returned)="goBack($event)"
                  />
                }
              </phx-panel>
            }
          }
        </div>
      }
    </ng-template>
  `,
  styleUrls: ['../shared/page.css', '../shared/header.css', '../shared/tabs.css'],
  styles: `
    phx-tab-group {
      flex: 0 0 auto;
    }
    :host(.beside) {
      gap: 16px;
      overflow: visible;
    }
    :host(.beside) phx-tab-group {
      --phx-tabs-bleed: 1rem;
    }
    :host(.beside) .page {
      padding-top: 16px;
    }
    :host(.beside) .page > keel-kube-overview:first-child {
      margin-top: -16px;
    }
    .note {
      margin: 12px 0 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .note:first-child {
      margin: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeWorkloadComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly navigation = inject(KeelNavigation);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly document = inject(DOCUMENT);
  private readonly destroyRef = inject(DestroyRef);
  private readonly id = String(injectKeelViewContext().params['id'] ?? '');
  private readonly group = viewChild(PhxTabGroupComponent);
  protected readonly yaml = inject(KubeYamlStore);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  protected readonly aside = injectAside();

  private turn = 0;
  private reading = false;
  private outdated = false;
  private gone = false;
  private allowed = false;

  readonly page = signal<WorkloadPage | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly acting = signal<Acting | null>(null);
  readonly outcome = signal<Outcome | null>(null);
  readonly tab = signal<WorkloadTab>(tabNamed(this.route.snapshot.fragment));
  readonly replicas = new FormControl<number | null>(null);
  readonly choice = linkedSignal<readonly PodView[], LogChoice | null>({
    source: () => this.page()?.pods ?? [],
    computation: (pods, previous) => {
      const held = previous?.value ?? null;
      if (held !== null && (pods.length === 0 || stillThere(pods, held))) {
        return held;
      }
      const pod = pods[0];
      const container = pod === undefined ? undefined : mainContainer(pod);
      if (pod === undefined || container === undefined) {
        return null;
      }
      const every = held?.pod === null || pods.length > 1;
      return { pod: every ? null : pod.name, container: container.name, previous: false };
    },
    equal: sameChoice,
  });

  protected readonly logSource = computed(() => workloadLog(this.page()?.id ?? this.id));
  protected readonly editable = computed(() => this.page()?.actionsReason === null);
  protected readonly tabs = computed(() =>
    this.editable() || this.tab() === 'yaml' ? TABS : TABS.filter((entry) => entry.id !== 'yaml'),
  );
  protected readonly notice = computed(() =>
    this.tab() === 'yaml' && this.yaml.problem() !== null ? null : this.outcome(),
  );
  protected readonly busy = computed(() => this.acting() !== null || this.yaml.applying());
  protected readonly keys = KEYS;
  protected readonly yamlKeys = YAML_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly lostKey = LOST_ERROR;
  protected readonly appearance: PhxTabGroupAppearance = this.aside === null ? 'header' : 'flush';
  protected readonly chipColor = chipColor;
  protected readonly tabbed = this.aside === null;
  protected readonly tabIndex = computed(() =>
    this.tabs().findIndex((entry) => entry.id === this.tab()),
  );

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly readiness = computed(() => {
    const page = this.page();
    return page === null ? null : readiness(page, this.translate);
  });
  protected readonly managedBy = computed(() => {
    const manager = this.page()?.manager;
    return manager ? managerBadge(manager.tool, this.translate) : null;
  });
  protected readonly restartable = computed(
    () => this.page()?.actions.includes('restart') === true,
  );
  protected readonly returnTo = computed(() => {
    const page = this.page();
    return page?.actions.includes('rollback') ? previousVersion(page.versions) : null;
  });
  protected readonly finite = computed(() => FINITE_KINDS.includes(this.page()?.kind ?? ''));
  protected readonly blocked = computed(() => {
    const page = this.page();
    return [page?.reason, page?.podsReason].some((reason) => !!reason && REFUSALS.includes(reason));
  });
  protected readonly silentText = computed(() => {
    const page = this.page();
    return page?.reason
      ? this.i18n.t(KEYS.silent, {
          reason: this.i18n.t(page.reason),
          time: moment(page.seenAt, this.dates),
        })
      : '';
  });
  constructor() {
    effect(() => {
      const error = this.failure();
      if (error !== null && WITHDRAWN.includes(error.code) && !this.unsaved()) {
        untracked(() => {
          this.page.set(null);
          this.yaml.forget();
        });
      }
    });
    injectAsideAbout(() => {
      const page = this.page();
      return page === null
        ? null
        : {
            name: page.name,
            kind: this.i18n.t(`kube.workload.kind.${page.kind}`),
            namespace: page.namespace,
            cluster: page.cluster,
          };
    });
    injectTabName(WORKLOAD_GET, () => {
      const page = this.page();
      return page === null
        ? null
        : {
            id: this.id,
            cluster: page.clusterId,
            name: page.name,
            kind: this.i18n.t(`kube.workload.kind.${page.kind}`),
          };
    });
    this.load();
    this.yaml.sent.pipe(takeUntilDestroyed()).subscribe(() => {
      const problem = this.yaml.problem();
      if (this.tab() !== 'yaml' && problem !== null) {
        this.outcome.set(problem);
      }
      this.load();
    });
    invalidations(inject(KeelEvents).dataInvalidate$, () => EVENT_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    interval(POLL_MS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.poll());
    this.destroyRef.onDestroy(() => (this.gone = true));
  }

  load(): void {
    if (this.gone) {
      return;
    }
    const turn = ++this.turn;
    this.reading = true;
    this.outdated = false;
    this.client.call<WorkloadPage>(WORKLOAD_GET, { id: this.id }).subscribe({
      next: (envelope) => this.settle(turn, envelope),
      error: (error: unknown) => this.settle(turn, { ok: false, error: callErrorOf(error) }),
    });
  }

  refresh(): void {
    if (this.reading) {
      this.outdated = true;
    } else {
      this.load();
    }
  }

  restart(): Promise<void> {
    const name = this.page()?.name ?? '';
    return this.perform({
      acting: 'restart',
      func: WORKLOAD_RESTART,
      params: { id: this.id },
      confirm: {
        title: this.i18n.t(KEYS.restartTitle, { name }),
        text: this.i18n.t(KEYS.restartText),
        confirmLabel: this.i18n.t(KEYS.restart),
      },
    });
  }

  scale(): Promise<void> {
    const page = this.page();
    const replicas = this.replicas.value;
    if (page === null || replicas === null) {
      return Promise.resolve();
    }
    const manager = page.manager;
    const text = this.i18n.t(KEYS.managedScale, {
      manager: manager === null ? '' : this.managerName(manager),
      name: page.name,
      replicas,
    });
    return this.perform({
      acting: 'scale',
      func: WORKLOAD_SCALE,
      params: { id: this.id, replicas, managed: manager !== null },
      confirm: manager === null ? null : this.puttingBack(manager, text),
    });
  }

  goBack(version: VersionView): Promise<void> {
    const page = this.page();
    if (page === null) {
      return Promise.resolve();
    }
    const { number } = version;
    const manager = page.manager;
    const confirm =
      manager === null
        ? {
            title: this.i18n.t(KEYS.backTitle, { number }),
            text: this.i18n.t(KEYS.backText, { number, image: versionText(version.images) }),
            confirmLabel: this.i18n.t(KEYS.back),
          }
        : this.puttingBack(
            manager,
            this.i18n.t(KEYS.managedBack, {
              manager: this.managerName(manager),
              name: page.name,
              number,
            }),
          );
    return this.perform({
      acting: 'rollback',
      func: WORKLOAD_ROLLBACK,
      params: { id: this.id, number, managed: manager !== null },
      confirm,
    });
  }

  deletePod(pod: PodView): Promise<void> {
    return this.perform({
      acting: 'delete_pod',
      func: WORKLOAD_POD_DELETE,
      params: { id: this.id, pod: pod.name, uid: pod.uid },
      confirm: {
        title: this.i18n.t(KEYS.deleteTitle, { pod: pod.name }),
        text: this.i18n.t(KEYS.deleteText),
        confirmLabel: this.i18n.t(KEYS.deleteLabel),
        destructive: true,
      },
    });
  }

  openLogs(choice: LogChoice): void {
    this.choice.set(choice);
    this.show('logs');
  }

  openPod(pod: PodView): void {
    const container = mainContainer(pod);
    if (container !== undefined) {
      this.openLogs({ pod: pod.name, container: container.name, previous: false });
    }
  }

  async selectTab(index: number): Promise<void> {
    const next = this.tabs()[index]?.id ?? 'overview';
    if (next === this.tab()) {
      return;
    }
    if (this.tab() === 'yaml' && !this.yaml.applying()) {
      if (this.yaml.dirty()) {
        this.group()?.selectedIndex.set(this.tabIndex());
        if (!(await this.yaml.mayLeave())) {
          return;
        }
      }
      this.yaml.forget();
    }
    this.show(next);
  }

  show(tab: WorkloadTab): void {
    if (this.unsaved()) {
      this.workspace?.agree?.();
    }
    this.tab.set(tab);
    void this.router.navigate([], {
      relativeTo: this.route,
      fragment: tab === 'overview' ? undefined : tab,
      queryParamsHandling: 'preserve',
      replaceUrl: true,
    });
  }

  edit(): void {
    this.show('yaml');
    this.aside?.widen?.();
  }

  unsaved(): boolean {
    return this.yaml.unsaved();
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

  protected badge(tab: WorkloadTab): number | null {
    const page = this.page();
    if (tab === 'pods') {
      return page?.podsTotal || null;
    }
    return (tab === 'versions' && page?.versions.length) || null;
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected unread(reason: string): string {
    return this.i18n.t(KEYS.unread, { reason: this.i18n.t(reason) });
  }

  protected staleText(error: CallError): string {
    const page = this.page();
    return this.i18n.t(KEYS.stale, {
      reason: this.describe(error),
      time: page === null ? '' : moment(page.seenAt, this.dates),
    });
  }

  private poll(): void {
    const page = this.page();
    if (
      !this.reading &&
      page !== null &&
      page.status !== 'ready' &&
      this.document.visibilityState === 'visible'
    ) {
      this.load();
    }
  }

  private settle(turn: number, answer: Envelope<WorkloadPage>): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    this.reading = false;
    const envelope = this.judged(answer);
    if (envelope.ok) {
      this.allowed ||= envelope.data.reason !== NAMESPACE_REASON;
      const first = this.page() === null;
      if (first && envelope.data.actionsReason !== null && this.tab() === 'yaml') {
        this.tab.set('overview');
      }
      this.page.set(envelope.data);
      this.failure.set(null);
      if (!this.replicas.dirty) {
        this.replicas.setValue(envelope.data.replicas);
      }
      if (envelope.data.live) {
        this.replicas.enable();
      } else {
        this.replicas.disable();
      }
    } else {
      this.failure.set(envelope.error);
    }
    if (this.outdated) {
      this.load();
    }
  }

  private judged(answer: Envelope<WorkloadPage>): Envelope<WorkloadPage> {
    return answer.ok && this.allowed && answer.data.reason === NAMESPACE_REASON
      ? { ok: false, error: { code: 'forbidden', key: NAMESPACE_REASON } }
      : answer;
  }

  private managerName(manager: ManagerView): string {
    return this.i18n.t(`kube.workload.manager.${manager.tool}`);
  }

  private puttingBack(manager: ManagerView, text: string): PhxConfirmOptions {
    return {
      title: this.i18n.t(KEYS.managedTitle, { manager: this.managerName(manager) }),
      text,
      confirmLabel: this.i18n.t(KEYS.changeAnyway),
      destructive: true,
    };
  }

  private async perform(request: Request): Promise<void> {
    if (this.acting() !== null) {
      return;
    }
    this.acting.set(request.acting);
    this.outcome.set(null);
    try {
      if (request.confirm !== null && !(await this.confirmed(request.confirm))) {
        return;
      }
      let answer = await this.send(request.func, request.params);
      if (answer !== null && !answer.ok && this.unconfirmed(answer.error, request)) {
        const { manager, name } = answer.error.params ?? {};
        const text = this.i18n.t(KEYS.managedChange, { manager, name });
        const options = {
          title: this.i18n.t(KEYS.managedTitle, { manager }),
          text,
          confirmLabel: this.i18n.t(KEYS.changeAnyway),
          destructive: true,
        };
        if (!(await this.confirmed(options))) {
          return;
        }
        answer = await this.send(request.func, { ...request.params, managed: true });
      }
      this.report(request, answer);
    } finally {
      this.acting.set(null);
    }
  }

  private unconfirmed(error: CallError, request: Request): boolean {
    return error.key === MANAGED_ERROR && request.params['managed'] === false;
  }

  private async confirmed(options: PhxConfirmOptions): Promise<boolean> {
    return (await this.confirms.confirm(options)) && !this.gone;
  }

  private send(func: string, params: unknown): Promise<Envelope<WorkloadDone> | null> {
    return firstValueFrom(this.client.call<WorkloadDone>(func, params)).catch(() => null);
  }

  private report(request: Request, answer: Envelope<WorkloadDone> | null): void {
    if (answer === null || (!answer.ok && answer.error.key === LOST_ERROR)) {
      this.outcome.set({ kind: 'lost' });
    } else if (!answer.ok) {
      this.outcome.set({ kind: 'failed', error: answer.error });
    } else {
      if (request.acting === 'scale') {
        this.replicas.markAsPristine();
        this.replicas.setValue(answer.data.wanted);
      }
      this.toasts.success(this.i18n.t(answer.data.seen ? KEYS.done : KEYS.doneUnread));
    }
    this.load();
  }
}
