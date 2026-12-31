import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  linkedSignal,
  signal,
  viewChild,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { Action, CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelNavigation,
  RETRY_KEY,
  actionOf,
  describeError,
  iconOf,
  injectKeelViewContext,
  invalidations,
  isHidden,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import {
  ACTION_IDS,
  CONTAINER_GET,
  CONTAINER_LIST,
  EVENT_MASKS,
  KEYS,
  REMOVE_ACTION,
  STATUS_TONES,
  callErrorOf,
  type ContainerPage,
} from './container';
import { ContainersLogsComponent } from './logs.component';
import { ContainersOverviewComponent } from './overview.component';
import { ContainersTerminalComponent } from './terminal.component';

export type ContainerTab = 'overview' | 'logs' | 'terminal';

interface TabEntry {
  id: ContainerTab;
  label: string;
  icon: PhxIconName;
}

interface Offered {
  action: Action;
  label: string;
  icon: PhxIconName | null;
}

const TABS: readonly TabEntry[] = [
  { id: 'overview', label: KEYS.tabOverview, icon: 'info' },
  { id: 'logs', label: KEYS.tabLogs, icon: 'history' },
  { id: 'terminal', label: KEYS.tabTerminal, icon: 'terminal' },
];

const WARNED: readonly string[] = ['violates', 'failed', 'restarting'];

@Component({
  selector: 'keel-containers-container',
  imports: [
    NgTemplateOutlet,
    ContainersLogsComponent,
    ContainersOverviewComponent,
    ContainersTerminalComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
  ],
  host: {
    '(window:beforeunload)': 'holdUnload($event)',
  },
  template: `
    @if (page(); as page) {
      <ng-container *ngTemplateOutlet="header" />
      <phx-tab-group
        appearance="header"
        [selectedIndex]="tabIndex()"
        (selectedIndexChange)="selectTab($event)"
      >
        @for (entry of tabs(); track entry.id) {
          <phx-tab [label]="t(entry.label)" [icon]="entry.icon">
            @if (entry.id === 'terminal') {
              @if (terminalVisited()) {
                <div class="page">
                  @if (current() === 'terminal') {
                    <ng-container *ngTemplateOutlet="head" />
                  }
                  <keel-containers-terminal [container]="page.id" [offer]="page.terminal ?? null" />
                </div>
              }
            } @else if (current() === entry.id) {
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
        <phx-page-header
          compact
          [title]="page.name"
          leading="close"
          tabbed
          (leadingClick)="leave()"
        >
          <span phxTitleSuffix class="place">
            {{ page.server }}
            @if (page.project) {
              · {{ t(keys.stack, { name: page.project }) }}
            }
          </span>
          <span phxActions class="status" [attr.data-tone]="tone()">
            {{ t('containers.container.status.' + page.status) }}
          </span>
          @if (offered().length) {
            <div phxToolbar class="buttons">
              @for (entry of offered(); track entry.action.id; let first = $first) {
                <button
                  [phxButton]="first ? 'primary' : 'default'"
                  type="button"
                  [icon]="entry.icon"
                  [attr.data-action]="entry.action.id"
                  [attr.aria-label]="entry.label"
                  [title]="entry.label"
                  [loading]="acting() === entry.action.id"
                  [disabled]="acting() !== null"
                  (click)="act(entry.action)"
                >
                  @if (entry.action.id !== removing) {
                    {{ entry.label }}
                  }
                </button>
              }
            </div>
          }
        </phx-page-header>
      }
    </ng-template>

    <ng-template #head>
      @if (page(); as page) {
        @if (page.note) {
          <phx-banner class="note" [status]="noteStatus()">{{ page.note }}</phx-banner>
        }
        @if (page.isStale) {
          <phx-banner class="silent" status="warning">{{ staleText() }}</phx-banner>
        }
        @if (removed()) {
          <phx-banner class="removed" status="warning">{{ t(keys.removed) }}</phx-banner>
        } @else {
          @if (problem(); as error) {
            <phx-banner class="stale" status="warning">
              {{ t(keys.unreloaded, { reason: describe(error) }) }}
              <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
                {{ t(retry) }}
              </button>
            </phx-banner>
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
              <keel-containers-overview [page]="page" />
            }
            @case ('logs') {
              <keel-containers-logs
                [container]="page.id"
                [name]="page.name"
                [engineId]="page.engineId"
                [isRunning]="page.isRunning"
                (outdated)="refresh()"
              />
            }
          }
        </div>
      }
    </ng-template>
  `,
  styleUrls: ['../shared/tabs.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      overflow-y: auto;
    }
    phx-tab-group {
      flex: 0 0 auto;
    }
    .page {
      display: flex;
      flex-direction: column;
      gap: 16px;
      padding-top: 4px;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .place {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      align-self: center;
      overflow-wrap: anywhere;
    }
    .status {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      min-height: var(--phx-control-height);
      font: var(--phx-text-14);
      white-space: nowrap;
    }
    .status::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .status[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .status[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .status[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 1px;
    }
    .buttons > button:not(:first-child) {
      border-top-left-radius: 0;
      border-bottom-left-radius: 0;
    }
    .buttons > button:not(:last-child) {
      border-top-right-radius: 0;
      border-bottom-right-radius: 0;
    }
    phx-banner {
      display: block;
    }
    @media (min-width: 641px) {
      keel-containers-terminal {
        --keel-terminal-height: clamp(260px, calc(100dvh - 560px), 430px);
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersContainerComponent {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly terminal = viewChild(ContainersTerminalComponent);
  private readonly id = String(injectKeelViewContext().params['id'] ?? '');

  private turn = 0;
  private reading = false;
  private outdated = false;
  private gone = false;

  readonly page = signal<ContainerPage | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly acting = signal<string | null>(null);
  readonly tab = signal<ContainerTab>('overview');
  private readonly list = signal<Descriptor | null>(null);
  private readonly listFailure = signal<CallError | null>(null);
  protected readonly problem = computed(() => this.failure() ?? this.listFailure());
  protected readonly removed = computed(() => this.failure()?.code === 'not_found');

  protected readonly tabs = computed(() => {
    const offered = (this.page()?.terminal ?? null) !== null || this.terminal()?.used() === true;
    return TABS.filter(({ id }) => id !== 'terminal' || offered);
  });
  protected readonly current = computed<ContainerTab>(
    () => this.tabs().find((entry) => entry.id === this.tab())?.id ?? 'overview',
  );
  protected readonly terminalVisited = linkedSignal<ContainerTab, boolean>({
    source: () => this.current(),
    computation: (tab, previous) => tab === 'terminal' || previous?.value === true,
  });
  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly removing = REMOVE_ACTION;
  protected readonly tabIndex = computed(() =>
    this.tabs().findIndex((entry) => entry.id === this.current()),
  );

  protected readonly tone = computed(() => {
    const page = this.page();
    return page === null ? 'muted' : STATUS_TONES[page.status];
  });
  protected readonly noteStatus = computed(() =>
    WARNED.includes(this.page()?.status ?? '') ? 'warning' : 'info',
  );
  protected readonly offered = computed<Offered[]>(() => {
    const page = this.page();
    const descriptor = this.list();
    if (page === null || descriptor === null || this.removed()) {
      return [];
    }
    return ACTION_IDS.flatMap((id) => {
      const action = actionOf(descriptor, id);
      if (action === null || isHidden(action, { ...page }, { principal: null, params: {} })) {
        return [];
      }
      const label = this.runner.label({ descriptor, action });
      return [{ action, label, icon: iconOf(action) }];
    });
  });
  protected readonly staleText = computed(() => {
    const page = this.page();
    if (page === null) {
      return '';
    }
    const reason = page.reason ?? '';
    return page.seenAt === null
      ? this.i18n.t(KEYS.staleUnknown, { reason })
      : this.i18n.t(KEYS.stale, {
          reason,
          time: this.dates.format(page.seenAt, {
            month: 'short',
            day: 'numeric',
            hour: '2-digit',
            minute: '2-digit',
            hourCycle: 'h23',
          }),
        });
  });

  constructor() {
    this.load();
    invalidations(inject(KeelEvents).dataInvalidate$, () => EVENT_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  load(): void {
    if (this.gone) {
      return;
    }
    const turn = ++this.turn;
    this.reading = true;
    this.outdated = false;
    this.describeList();
    this.client.call<ContainerPage>(CONTAINER_GET, { id: this.id }).subscribe({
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

  async act(action: Action): Promise<void> {
    const page = this.page();
    const descriptor = this.list();
    if (page === null || descriptor === null || this.acting() !== null) {
      return;
    }
    this.acting.set(action.id);
    try {
      const outcome = await this.runner.run({ descriptor, action, rows: [{ ...page }] });
      if (outcome?.ok && action.id === REMOVE_ACTION) {
        this.terminal()?.close();
        await this.leave();
      } else {
        this.load();
      }
    } finally {
      this.acting.set(null);
    }
  }

  selectTab(index: number): void {
    this.tab.set(this.tabs()[index]?.id ?? 'overview');
  }

  unsaved(): boolean {
    return this.terminal()?.live() === true;
  }

  async leave(): Promise<void> {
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

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private describeList(): void {
    this.descriptors.get(CONTAINER_LIST).then(
      (descriptor) => {
        this.list.set(descriptor);
        this.listFailure.set(null);
      },
      (error: unknown) => this.listFailure.set(callErrorOf(error)),
    );
  }

  private settle(turn: number, envelope: Envelope<ContainerPage>): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    this.reading = false;
    if (envelope.ok) {
      this.page.set(envelope.data);
      this.failure.set(null);
    } else {
      this.failure.set(envelope.error);
      if (envelope.error.code === 'not_found' && this.terminal()?.used() !== true) {
        this.page.set(null);
      }
    }
    if (this.outdated) {
      this.load();
    }
  }
}
