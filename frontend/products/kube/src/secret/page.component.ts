import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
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
import type { CallError } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  injectKeelViewContext,
  invalidations,
} from '@globalart/keel/renderer';
import {
  PhxChipComponent,
  PhxPageHeaderComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
  type PhxTabGroupAppearance,
  PhxTooltipDirective,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import { filter } from 'rxjs';
import { ageText, eventRows, missingPart, missingText, placeText } from '../object/format';
import { elsewhere, objectPick, type Opening } from '../object/object';
import { injectAside, injectAsideAbout } from '../shared/aside';
import { callErrorOf } from '../shared/call';
import { managerBadge } from '../shared/chip';
import { KubeEventsPanelComponent } from '../shared/events-panel.component';
import { keptPage, lostRefusal } from '../shared/held';
import { KubeNoticesComponent } from '../shared/notices.component';
import { KubePendingComponent } from '../shared/pending.component';
import { Reader } from '../shared/reader';
import { KubeRefusalComponent } from '../shared/refusal.component';
import { replaceScreen } from '../shared/replace';
import { injectTabName } from '../shared/tab-name';
import { KEYS } from '../workload/workload';
import { KubeSecretOverviewComponent } from './overview.component';
import { SECRET_GET, SECRET_MASKS, changes, type SecretPage } from './secret';

export type SecretTab = 'overview' | 'events';

interface SecretTabEntry {
  id: SecretTab;
  label: string;
  icon: PhxIconName;
}

const TABS: readonly SecretTabEntry[] = [
  { id: 'overview', label: KEYS.tabOverview, icon: 'info' },
  { id: 'events', label: KEYS.events, icon: 'list-checks' },
];

@Component({
  selector: 'keel-kube-secret-page',
  imports: [
    NgTemplateOutlet,
    KubeEventsPanelComponent,
    KubeNoticesComponent,
    KubePendingComponent,
    KubeRefusalComponent,
    KubeSecretOverviewComponent,
    PhxChipComponent,
    PhxPageHeaderComponent,
    PhxTabComponent,
    PhxTabGroupComponent,
    PhxTooltipDirective,
  ],
  template: `
    @if (page(); as page) {
      @if (page.refusal; as refusal) {
        <div class="page">
          <ng-container *ngTemplateOutlet="header" />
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
        <phx-tab-group
          [appearance]="appearance"
          [selectedIndex]="tabIndex()"
          (selectedIndexChange)="selectTab($event)"
        >
          @for (entry of tabs; track entry.id) {
            <phx-tab
              [label]="t(entry.label)"
              [icon]="aside === null ? entry.icon : null"
              [badge]="entry.id === 'events' ? page.events.length || null : null"
            >
              @if (current() === entry.id) {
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
          @if (unmanaged(); as text) {
            <span phxTitleSuffix class="age managed-missing">{{ text }}</span>
          }
          @if (age(); as age) {
            <span phxTitleSuffix class="age">{{ age }}</span>
          }
          @if (aside === null) {
            <span phxTitleSuffix class="place">{{ place() }}</span>
          }
        </phx-page-header>
      }
    </ng-template>

    <ng-template #content>
      @if (page(); as page) {
        <div class="page">
          <keel-kube-notices
            [lost]="lost()"
            [stale]="reader.failure()"
            [failed]="failed()"
            (retried)="load()"
          />
          @switch (current()) {
            @case ('overview') {
              <keel-kube-secret-overview
                [page]="page"
                [screens]="screens()"
                (opened)="open($event)"
              />
            }
            @case ('events') {
              <keel-kube-events-panel [rows]="events()" [missing]="eventsMissing()" />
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
  `,
  host: { '[class.beside]': 'aside !== null' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeSecretPageComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly pick = objectPick(injectKeelViewContext().params);
  protected readonly aside = injectAside();

  protected readonly reader = new Reader<SecretPage>(() =>
    this.client.call<SecretPage>(SECRET_GET, this.pick),
  );
  readonly page = keptPage(this.reader.data);
  readonly tab = signal<string>(this.route.snapshot.fragment ?? 'overview');
  readonly screens = signal<ReadonlySet<string>>(new Set());
  readonly failed = signal<CallError | null>(null);

  protected readonly tabs = TABS;
  protected readonly appearance: PhxTabGroupAppearance = this.aside === null ? 'header' : 'flush';
  protected readonly tabbed = computed(() => this.aside === null && this.page()?.refusal === null);

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly current = computed<SecretTab>(
    () => TABS.find((entry) => entry.id === this.tab())?.id ?? 'overview',
  );
  protected readonly tabIndex = computed(() =>
    TABS.findIndex((entry) => entry.id === this.current()),
  );
  protected readonly lost = lostRefusal(this.page, this.reader.data);
  protected readonly place = computed(() => {
    const page = this.page();
    return page === null ? '' : placeText(page);
  });
  protected readonly managedBy = computed(() => {
    const managed = this.page()?.managed;
    return managed ? managerBadge(managed.by, this.translate) : null;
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
  protected readonly events = computed(() => {
    const page = this.page();
    return page === null ? [] : eventRows(page, this.dates, this.translate);
  });
  protected readonly eventsMissing = computed(() => {
    const page = this.page();
    return page === null ? null : missingPart(page, 'events');
  });

  constructor() {
    const moved = elsewhere(this.pick);
    if (moved !== null) {
      replaceScreen(moved, this.navigation, this.router, this.workspace, this.aside);
      return;
    }
    injectAsideAbout(() => {
      const page = this.page();
      return page === null ? null : { ...page, cluster: page.cluster.name };
    });
    injectTabName(SECRET_GET, () => {
      const page = this.page();
      return page === null
        ? null
        : { id: this.pick.id, cluster: page.cluster.id, name: page.name, kind: page.kind };
    });
    this.load();
    const events = inject(KeelEvents).dataInvalidate$;
    invalidations(events, () => SECRET_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.reader.refresh());
    events
      .pipe(
        filter((event) => changes(event, this.page()?.object ?? this.pick.id)),
        takeUntilDestroyed(),
      )
      .subscribe(() => this.reader.refresh());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => this.reader.close());
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
  }

  selectTab(index: number): void {
    const next = TABS[index]?.id ?? 'overview';
    if (next === this.current()) {
      return;
    }
    this.tab.set(next);
    void this.router.navigate([], {
      relativeTo: this.route,
      fragment: next === 'overview' ? undefined : next,
      queryParamsHandling: 'preserve',
      replaceUrl: true,
    });
  }

  open(target: Opening): void {
    void this.navigation.screen(target);
  }

  leave(): void {
    this.navigation.leave();
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.screens.set(new Set(listed.map((entry) => entry.name)));
    } catch (error: unknown) {
      this.failed.set(callErrorOf(error));
    }
  }
}
