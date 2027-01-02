import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelDescriptors, KeelEvents, KeelI18n } from '@globalart/keel/client';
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
  PhxCommandLineComponent,
} from '@globalart/phoenix-ui';
import { KEYS as CONNECT_KEYS } from '../cluster-connect/connect';
import { injectAside, injectAsideAbout } from '../shared/aside';
import { callErrorOf } from '../shared/call';
import { KubeCardComponent } from '../shared/card.component';
import { KubeNoticesComponent } from '../shared/notices.component';
import { KubePendingComponent } from '../shared/pending.component';
import { Reader } from '../shared/reader';
import { KubeRefusalComponent } from '../shared/refusal.component';
import { overviewParams, shownText } from '../shared/showing';
import { injectTabName } from '../shared/tab-name';
import { CHART_GET, CHART_KEYS, CHART_MASKS, type ChartPage } from './chart';
import { KubeChartFactsComponent } from './facts.component';
import { KubeChartInstalledComponent } from './installed.component';
import { REPOSITORY_LIST } from './repository';
import { KubeChartVersionsComponent } from './versions.component';

@Component({
  selector: 'keel-kube-chart-page',
  imports: [
    KubeCardComponent,
    KubeChartFactsComponent,
    KubeChartInstalledComponent,
    KubeChartVersionsComponent,
    PhxCommandLineComponent,
    KubeNoticesComponent,
    KubePendingComponent,
    KubeRefusalComponent,
    PhxChipComponent,
    PhxPageHeaderComponent,
  ],
  template: `
    @if (page(); as page) {
      <div class="page">
        <phx-page-header
          [compact]="aside === null"
          [plain]="aside !== null"
          [title]="page.chart.name"
          [leading]="aside === null ? 'close' : null"
          (leadingClick)="leave()"
        >
          @if (page.chart.deprecated) {
            <phx-chip phxTitleSuffix rounded dot class="deprecated" color="warning">
              {{ t(keys.deprecated) }}
            </phx-chip>
          }
          @if (aside === null) {
            <span phxTitleSuffix class="place">
              {{ page.chart.version }} · {{ page.repository.name }}
            </span>
          }
        </phx-page-header>
        @if (page.chart.description; as description) {
          <p class="about">{{ description }}</p>
        }
        <keel-kube-notices [stale]="reader.failure()" [failed]="failed()" (retried)="load()" />
        <div class="columns">
          <div class="column">
            @if (page.cluster; as cluster) {
              @let heading = t(keys.installed, { cluster: cluster.name });
              <keel-kube-card data-section="installed" [heading]="heading" [note]="narrowed()">
                @if (page.refusal; as refusal) {
                  <div class="refused">
                    <keel-kube-refusal
                      [refusal]="refusal"
                      [cluster]="cluster.id"
                      [screens]="screens()"
                      (retried)="load()"
                    />
                  </div>
                } @else {
                  <keel-kube-chart-installed
                    [releases]="page.installed"
                    [unread]="page.unread"
                    [everywhere]="page.everywhere"
                    [chosen]="narrowed() !== null"
                    [label]="heading"
                  />
                }
              </keel-kube-card>
            }
            <keel-kube-card data-section="versions" [heading]="t(keys.versions)">
              <keel-kube-chart-versions
                [versions]="page.versions"
                [cut]="page.versionsCut"
                [installed]="page.cluster !== null && page.refusal === null"
              />
            </keel-kube-card>
          </div>
          <div class="column">
            <keel-kube-card data-section="command" [heading]="t(keys.install)">
              <phx-command-line
                wrap
                [text]="page.command"
                [label]="t(keys.command)"
                [copyLabel]="t(connect.copyCommand)"
              />
              @if (page.repository.needsLogin) {
                <p class="note login">
                  {{ t(page.repository.kind === 'oci' ? keys.loginOci : keys.loginIndex) }}
                </p>
              }
              <p class="note">{{ t(keys.installNote) }}</p>
            </keel-kube-card>
            <keel-kube-card data-section="chart" [heading]="t(keys.title)">
              <keel-kube-chart-facts
                [page]="page"
                [linked]="screens().has(repositoryList)"
                (opened)="openRepositories()"
              />
            </keel-kube-card>
          </div>
        </div>
      </div>
    } @else {
      <keel-kube-pending [failure]="reader.failure()" (retried)="load()" />
    }
  `,
  styleUrls: ['../shared/page.css', '../shared/header.css', '../shared/columns.css'],
  styles: `
    .page {
      container: kube-chart / inline-size;
    }
    .about,
    .note {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    :host(.beside) {
      gap: 16px;
    }
    .refused,
    keel-kube-chart-facts {
      align-self: stretch;
    }
  `,
  host: { 'data-view': 'kube.chart.get', '[class.beside]': 'aside !== null' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartPageComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly params = injectKeelViewContext().params;
  private readonly id = String(this.params['id'] ?? '');
  private readonly place = overviewParams(this.params);

  protected readonly aside = injectAside();

  protected readonly reader = new Reader<ChartPage>(() =>
    this.client.call<ChartPage>(CHART_GET, {
      id: this.id,
      ...(this.place.cluster !== '' && this.place),
    }),
  );
  readonly page = this.reader.data.asReadonly();
  readonly screens = signal<ReadonlySet<string>>(new Set());
  readonly failed = signal<CallError | null>(null);

  protected readonly narrowed = computed(() => {
    const page = this.page();
    return page === null || page.refusal !== null || page.namespaces === null
      ? null
      : shownText(page.namespaces, (key, params) => this.t(key, params));
  });

  protected readonly keys = CHART_KEYS;
  protected readonly connect = CONNECT_KEYS;
  protected readonly repositoryList = REPOSITORY_LIST;

  constructor() {
    injectTabName(CHART_GET, () => {
      const page = this.page();
      return page === null
        ? null
        : {
            id: page.chart.id,
            cluster: page.cluster?.id ?? this.place.cluster,
            name: page.chart.name,
            kind: this.i18n.t(CHART_KEYS.title),
          };
    });
    injectAsideAbout(() => {
      const page = this.page();
      return page === null
        ? null
        : {
            name: page.chart.name,
            kind: this.i18n.t(CHART_KEYS.title),
            namespace: null,
            cluster: page.cluster?.name ?? null,
          };
    });
    this.load();
    const events = inject(KeelEvents).dataInvalidate$;
    invalidations(events, () => CHART_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.reader.refresh());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => this.reader.close());
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
  }

  openRepositories(): void {
    const cluster = this.page()?.cluster?.id;
    void this.navigation.screen({
      screen: REPOSITORY_LIST,
      params: cluster === undefined ? {} : { cluster },
    });
  }

  leave(): void {
    this.navigation.leave();
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.screens.set(new Set(listed.map((entry) => entry.name)));
      this.failed.set(null);
    } catch (error: unknown) {
      this.failed.set(callErrorOf(error));
    }
  }
}
