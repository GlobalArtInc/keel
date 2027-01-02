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
  injectKeelViewContext,
  invalidations,
  keyOf,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxChipComponent,
  PhxIconButtonComponent,
  PhxPageHeaderComponent,
  PhxConfirmService,
  PhxPanelComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  type PhxTabGroupAppearance,
  PhxToolbarButtonComponent,
  PhxToolbarComponent,
  PhxTooltipDirective,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { injectAside, injectAsideAbout } from '../shared/aside';
import { callErrorOf } from '../shared/call';
import { chipColor, managerBadge, type StateChip } from '../shared/chip';
import { KubeEventsPanelComponent } from '../shared/events-panel.component';
import { keptPage, lostRefusal } from '../shared/held';
import { KubeNoticesComponent } from '../shared/notices.component';
import { OVERVIEW_KEYS } from '../shared/overview';
import { KubePendingComponent } from '../shared/pending.component';
import { Reader } from '../shared/reader';
import { KubeRefusalComponent } from '../shared/refusal.component';
import { replaceScreen } from '../shared/replace';
import { injectTabName } from '../shared/tab-name';
import { mainContainer } from '../workload/format';
import { KubeLogsComponent } from '../workload/logs.component';
import { KEYS, LOST_ERROR, type LogChoice, type LogPod } from '../workload/workload';
import { YAML_KEYS, YAML_TARGET, type YamlManager } from '../workload/yaml';
import { KubeYamlComponent } from '../workload/yaml.component';
import { KubeYamlStore } from '../workload/yaml.store';
import { ageText, eventRows, eventsLeftOut, missingPart, missingText, placeText } from './format';
import {
  DELETE_ACTION,
  KIND_REASON,
  OBJECT_DELETE,
  OBJECT_GET,
  OBJECT_KEYS,
  OBJECT_MASKS,
  TERMINAL_KEYS,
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
import { KubePodTerminalComponent } from './terminal.component';

export type ObjectTab = 'overview' | 'yaml' | 'events' | 'logs' | 'terminal';

const BROKEN_KEYS: readonly string[] = [LOST_ERROR, 'keel.error.unavailable'];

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
  { id: 'terminal', label: TERMINAL_KEYS.tab, icon: 'terminal' },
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
    KubeEventsPanelComponent,
    KubeLogsComponent,
    KubeNoticesComponent,
    KubeObjectOverviewComponent,
    KubePendingComponent,
    KubePodTerminalComponent,
    KubeRefusalComponent,
    KubeYamlComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxChipComponent,
    PhxIconButtonComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
    PhxToolbarButtonComponent,
    PhxToolbarComponent,
    PhxTooltipDirective,
  ],
  providers: [
    {
      provide: YAML_TARGET,
      useFactory: () => objectYaml(objectPick(injectKeelViewContext().params)),
    },
    KubeYamlStore,
  ],
  host: {
    '[class.beside]': 'aside !== null',
    '(window:beforeunload)': 'holdUnload($event)',
  },
  template: `
    @if (page(); as page) {
      @if (page.refusal; as refusal) {
        <div class="page">
          <ng-container *ngTemplateOutlet="header" />
          <ng-container *ngTemplateOutlet="keptNote" />
          <keel-kube-notices [failed]="failed()" />
          <keel-kube-refusal
            [refusal]="refusal"
            [cluster]="page.cluster.id"
            [screens]="screens()"
            (retried)="load()"
          />
        </div>
      } @else {
        <ng-container *ngTemplateOutlet="header" />
        @if (aside !== null) {
          <ng-container *ngTemplateOutlet="keptNote" />
        }
        <phx-tab-group
          [appearance]="appearance"
          [selectedIndex]="tabIndex()"
          (selectedIndexChange)="selectTab($event)"
        >
          @for (entry of tabs(); track entry.id) {
            <phx-tab
              [label]="t(entry.label)"
              [icon]="aside === null ? entry.icon : null"
              [badge]="entry.id === 'events' ? page.eventsTotal || null : null"
            >
              @if (entry.id === 'terminal') {
                @if (terminalVisited()) {
                  <div class="page">
                    @if (current() === 'terminal') {
                      <ng-container *ngTemplateOutlet="head" />
                    }
                    @if (page.actions.terminal; as offer) {
                      <keel-kube-pod-terminal
                        [pod]="podId"
                        [containers]="page.containers"
                        [offer]="offer"
                        [editable]="screens().has(editScreen)"
                        (edited)="editCluster(page.cluster.id)"
                      />
                    }
                  </div>
                }
              } @else if (current() === entry.id) {
                <ng-container *ngTemplateOutlet="content" />
              }
            </phx-tab>
          }
        </phx-tab-group>
      }
    } @else {
      <keel-kube-pending [failure]="reader.failure()" (retried)="load()" />
    }

    <ng-template #header>
      @if (page(); as page) {
        <phx-page-header
          [compact]="aside === null"
          [plain]="aside !== null"
          [title]="page.name"
          [leading]="aside === null ? 'close' : null"
          [tabbed]="tabbed()"
          (leadingClick)="leave()"
        >
          @if (status(); as status) {
            <phx-chip
              phxTitleSuffix
              rounded
              dot
              class="ready"
              [color]="chipColor(status.tone)"
              [attr.data-tone]="status.tone"
              [attr.tabindex]="page.status?.code ? 0 : null"
              [phxTooltip]="page.status?.code ?? ''"
            >
              {{ status.text }}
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
          @if (restarts(); as text) {
            <span phxTitleSuffix class="age restarts">{{ text }}</span>
          }
          @if (unmanaged(); as text) {
            <span phxTitleSuffix class="age managed-missing">{{ text }}</span>
          }
          @if (age(); as age) {
            <span phxTitleSuffix class="age">{{ age }}</span>
          }
          @if (aside === null) {
            <span phxTitleSuffix class="place">{{ place() }}</span>
          }
          @if (tools() !== null) {
            <phx-toolbar phxToolbar>
              @if (tools() === 'yaml') {
                @if (page.actions.edit.allowed) {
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
                }
                <button
                  phxToolbarButton
                  icon="copy"
                  class="copy-yaml"
                  [disabled]="yaml.opened() === null"
                  (click)="yaml.copy()"
                >
                  {{ t(yamlKeys.copy) }}
                </button>
              }
              @if (tools() === 'edit') {
                <button phxToolbarButton primary icon="pencil" class="edit-yaml" (click)="edit()">
                  {{ t(yamlKeys.edit) }}
                </button>
              }
            </phx-toolbar>
          }
          @if (removable() && aside === null) {
            <button
              phxToolbar
              phxButton
              type="button"
              icon="trash-2"
              class="delete"
              [loading]="sending()"
              (click)="remove()"
            >
              {{ t(deleteLabel) }}
            </button>
          }
          @if (removable() && aside !== null) {
            <span phxToolbar class="remove">
              <button
                phxIconButton="tonal"
                type="button"
                icon="trash-2"
                class="delete"
                [label]="t(deleteLabel)"
                [title]="t(deleteLabel)"
                [loading]="sending()"
                (click)="remove()"
              ></button>
            </span>
          }
        </phx-page-header>
      }
    </ng-template>

    <ng-template #keptNote>
      @if (kept(); as reason) {
        <phx-banner class="kept" status="warning" role="alert">{{ reason }}</phx-banner>
      }
    </ng-template>

    <ng-template #head>
      @if (page(); as page) {
        @if (aside === null) {
          <ng-container *ngTemplateOutlet="keptNote" />
        }

        <keel-kube-notices
          [lost]="lost()"
          [stale]="reader.failure()"
          [failed]="failed()"
          (retried)="load()"
        />
        @if (managedText(); as text) {
          @if (current() === 'overview') {
            <phx-banner class="managed" status="warning">{{ text }}</phx-banner>
          }
        }
      }
    </ng-template>

    <ng-template #content>
      @if (page(); as page) {
        <div class="page">
          <ng-container *ngTemplateOutlet="head" />

          @switch (current()) {
            @case ('overview') {
              @for (reason of actionNotes(); track reason) {
                <phx-banner class="no-actions" status="info">{{ t(reason) }}</phx-banner>
              }
              <keel-kube-object-overview
                [page]="page"
                [screens]="screens()"
                (opened)="open($event)"
                (eventsOpened)="show('events')"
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
                  <phx-panel [plain]="aside !== null"
                    ><p class="closed">{{ t(reason) }}</p></phx-panel
                  >
                }
              }
            }
            @case ('events') {
              <keel-kube-events-panel
                [rows]="events()"
                [missing]="eventsMissing()"
                [leftOut]="leftOutEvents()"
                [shown]="shownEvents()"
                [editable]="screens().has(editScreen)"
                (edited)="editCluster(page.cluster.id)"
              />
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
                  <phx-panel [plain]="aside !== null"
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
  styleUrls: ['../shared/page.css', '../shared/header.css', '../shared/tabs.css'],
  styles: `
    phx-tab-group {
      flex: 0 0 auto;
    }
    .remove {
      display: flex;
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
    @media (min-width: 641px) {
      keel-kube-pod-terminal {
        --keel-terminal-height: clamp(260px, calc(100dvh - 560px), 430px);
      }
    }
    .closed {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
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
  protected readonly aside = injectAside();
  private readonly group = viewChild(PhxTabGroupComponent);
  private readonly terminal = viewChild(KubePodTerminalComponent);
  protected readonly yaml = inject(KubeYamlStore);

  protected readonly reader = new Reader<ObjectPage>(() =>
    this.client.call<ObjectPage>(OBJECT_GET, this.pick),
  );
  readonly page = keptPage(
    this.reader.data,
    () => this.unsaved() || this.terminal()?.used() === true,
  );
  readonly tab = signal<string>(this.route.snapshot.fragment ?? 'overview');
  private readonly functions = signal<ReadonlyMap<string, Descriptor>>(new Map());
  readonly screens = computed<ReadonlySet<string>>(() => new Set(this.functions().keys()));
  readonly failed = signal<CallError | null>(null);
  readonly deleting = signal(false);
  readonly kept = signal<string | null>(null);
  private gone = false;
  private readonly asked = signal(false);
  protected readonly sending = computed(
    () => this.deleting() && this.asked() && this.confirms.confirms().length === 0,
  );

  protected readonly keys = OBJECT_KEYS;
  protected readonly chipColor = chipColor;
  protected readonly yamlKeys = YAML_KEYS;
  protected readonly editScreen = CLUSTER_EDIT;
  protected readonly deleteLabel = 'kube.object.action.delete';
  protected readonly logSource = podLog(this.pick.id);
  protected readonly podId = this.pick.id;
  protected readonly appearance: PhxTabGroupAppearance = this.aside === null ? 'header' : 'flush';
  protected readonly tabbed = computed(() => this.aside === null && this.page()?.refusal === null);

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly tabs = computed(() => {
    const page = this.page();
    const logs = page?.actions.logs.reason !== KIND_REASON;
    const terminal = page?.kind === 'Pod' && page.actions.terminal !== undefined;
    return TABS.filter(({ id }) => (id !== 'logs' || logs) && (id !== 'terminal' || terminal));
  });
  protected readonly current = computed<ObjectTab>(
    () => this.tabs().find((entry) => entry.id === this.tab())?.id ?? 'overview',
  );
  protected readonly tabIndex = computed(() =>
    this.tabs().findIndex((entry) => entry.id === this.current()),
  );
  protected readonly terminalVisited = linkedSignal<ObjectTab, boolean>({
    source: () => this.current(),
    computation: (tab, previous) => tab === 'terminal' || previous?.value === true,
  });
  protected readonly lost = lostRefusal(this.page, this.reader.data);
  protected readonly place = computed(() => {
    const page = this.page();
    return page === null ? '' : placeText(page);
  });
  protected readonly status = computed<StateChip | null>(() => {
    const page = this.page();
    const status = page?.status;
    const unread = page === null ? null : missingPart(page, 'status');
    if (unread !== null) {
      return { tone: 'neutral', text: missingText(KEYS.state, unread, this.translate) };
    }
    if (!status) {
      return page?.kind === 'Pod' && page.refusal === null ? { tone: 'neutral', text: '—' } : null;
    }
    const word = this.i18n.t(status.word, { count: status.count });
    return { tone: status.tone, text: status.text ? `${word}: ${status.text}` : word };
  });
  protected readonly restarts = computed(() => {
    const count = this.page()?.restarts ?? 0;
    const word = count === 1 ? OBJECT_KEYS.restartOnce : OBJECT_KEYS.restarts;
    return count > 0 ? this.i18n.t(word, { count }) : null;
  });
  protected readonly unmanaged = computed(() => {
    const page = this.page();
    const unread = page === null ? null : missingPart(page, 'managed');
    return unread === null
      ? null
      : missingText('kube.workload.column.manager', unread, this.translate);
  });
  protected readonly age = computed(() => {
    const createdAt = this.page()?.createdAt;
    return createdAt ? ageText(createdAt, Date.now(), this.translate) : null;
  });
  protected readonly manager = computed<YamlManager | null>(() => {
    const managed = this.page()?.managed;
    return managed ? { tool: managed.by, path: null } : null;
  });
  protected readonly managedBy = computed(() => {
    const managed = this.page()?.managed;
    return managed ? managerBadge(managed.by, this.translate) : null;
  });
  protected readonly managedText = computed(() => {
    const page = this.page();
    const managedBy = this.managedBy();
    if (!page || managedBy === null) {
      return null;
    }
    const title = this.i18n.t(KEYS.manages, { manager: managedBy.name, name: page.name });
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
  protected readonly leftOutEvents = computed(() => {
    const page = this.page();
    return page === null ? null : eventsLeftOut(page, this.translate);
  });
  protected readonly shownEvents = computed(() => {
    const page = this.page();
    return page === null || page.eventsTotal <= page.events.length
      ? null
      : this.i18n.t(OVERVIEW_KEYS.shown, {
          shown: page.events.length,
          total: page.eventsTotal,
        });
  });
  protected readonly logPods = computed<LogPod[]>(() => {
    const page = this.page();
    if (page === null || page.containers.length === 0) {
      return [];
    }
    const containers = page.containers.map(({ name, init, ready, restarts, status }) => ({
      name,
      init,
      ready,
      restarts,
      state: status,
    }));
    return [{ name: page.name, containers }];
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
      replaceScreen(moved, this.navigation, this.router, this.workspace, this.aside);
      return;
    }
    effect(() => {
      if (this.deleting() && this.confirms.confirms().length > 0) {
        this.asked.set(true);
      }
    });
    injectAsideAbout(() => {
      const page = this.page();
      return page === null ? null : { ...page, cluster: page.cluster.name };
    });
    injectTabName(OBJECT_GET, () => {
      const page = this.page();
      return page === null
        ? null
        : { id: this.pick.id, cluster: page.cluster.id, name: page.name, kind: page.kind };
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
      if (this.yaml.unsaved()) {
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

  async remove(): Promise<void> {
    const page = this.page();
    const descriptor = this.functions().get(OBJECT_DELETE);
    if (page === null || descriptor === undefined || this.deleting()) {
      return;
    }
    this.asked.set(false);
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
        : this.asked() && BROKEN_KEYS.includes(outcome.error.key);
      this.kept.set(broken ? this.t(LOST_ERROR) : (result?.reason ?? null));
      this.load();
    } finally {
      this.deleting.set(false);
    }
  }

  open(target: Opening): void {
    void this.navigation.screen(target);
  }

  editCluster(id: string): void {
    this.open({ screen: CLUSTER_EDIT, params: { id } });
  }

  unsaved(): boolean {
    return this.yaml.unsaved() || this.terminal()?.live() === true;
  }

  async leave(): Promise<void> {
    if (this.yaml.unsaved() && !(await this.yaml.mayLeave())) {
      return;
    }
    if (this.terminal()?.live() && !(await (this.workspace?.confirmDiscard?.() ?? true))) {
      return;
    }
    this.navigation.leave();
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  private depart(page: ObjectPage): void {
    this.reader.close();
    this.yaml.forget();
    this.terminal()?.close();
    const list = listOf(page.object);
    const beside = this.aside !== null;
    if (beside || list === null || this.workspace === null || this.workspace.canLeave()) {
      this.navigation.leave();
    } else {
      const params = { cluster: page.cluster.id };
      void this.navigation.screen({ screen: list, params });
    }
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
