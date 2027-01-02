import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxIconComponent,
  PhxLoaderComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import {
  APP_CATALOG,
  APP_PARAM,
  HOSTING_CATALOG,
  HOSTING_INSTALL,
  KEYS,
  aboutKey,
  appName,
  dataDisk,
  kindKey,
  limitOf,
  madeContainersKey,
  madeDataKey,
  mebibytes,
  sizeText,
  type AppOffer,
  type HostingApp,
  type SystemInfo,
} from './apps';
import { AppsShelf, asked, readSystem } from './gate';
import { AppIconComponent } from './icon.component';
import { AppMeterComponent, type MeterAmounts } from './meter.component';

export interface Fact {
  name: string;
  value: string;
}

export interface AboutPage {
  id: string;
  name: string;
  kind: string;
  about: string;
  nocopy: string;
  installable: boolean;
  refusal: string | null;
  gets: string[];
  made: Fact[];
  version: string;
  license: string;
  website: string;
  websiteText: string;
}

@Component({
  selector: 'panel-apps-about',
  imports: [
    AppIconComponent,
    AppMeterComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  providers: [AppsShelf],
  template: `
    <phx-page-header
      compact
      [title]="title()"
      leading="back"
      [leadingLabel]="t(keys.title)"
      (leadingClick)="leave()"
    >
      @if (page(); as page) {
        <span phxTitleSuffix class="kind">{{ page.kind }}</span>
        <button
          phxActions
          phxButton="primary"
          type="button"
          icon="download"
          class="install"
          [disabled]="!page.installable"
          (click)="install()"
        >
          {{ t(keys.install) }}
        </button>
      }
    </phx-page-header>

    @switch (shelf.state().phase) {
      @case ('loading') {
        <div class="loading"><phx-loader [size]="24" /></div>
      }
      @case ('failed') {
        <phx-error [text]="failureText()" [retryLabel]="t(retry)" (retry)="load()" />
      }
      @case ('ready') {
        @if (page(); as page) {
          <div class="intro">
            <panel-app-icon [app]="page.id" size="big" />
            <p>{{ page.about }}</p>
          </div>
          @if (page.refusal; as refusal) {
            <phx-banner class="refused" status="danger" [title]="t(keys.refusedTitle, named())">
              {{ refusal }}
            </phx-banner>
          }
          <phx-banner class="nocopy" status="warning" [title]="t(keys.nocopyTitle)">
            {{ page.nocopy }}
          </phx-banner>
          <div class="pair">
            <div class="column">
              <phx-panel [title]="t(keys.pageGetsTitle)">
                <ul class="gets">
                  @for (line of page.gets; track line) {
                    <li>
                      <phx-icon name="check" [size]="16" /><span>{{ line }}</span>
                    </li>
                  }
                </ul>
              </phx-panel>
              <phx-panel [title]="t(keys.pageMadeTitle)">
                <dl class="made">
                  @for (fact of page.made; track fact.name) {
                    <dt>{{ fact.name }}</dt>
                    <dd>{{ fact.value }}</dd>
                  }
                </dl>
              </phx-panel>
            </div>
            <div class="column">
              <phx-panel class="needs" [title]="t(keys.pageNeeds)">
                <panel-app-meter
                  class="memory"
                  [name]="t(keys.meterMemory)"
                  [amounts]="memory()"
                  [addKey]="keys.meterAdds"
                  [app]="page.name"
                />
                <panel-app-meter
                  class="disk"
                  [name]="t(keys.meterDisk)"
                  [amounts]="disk()"
                  [addKey]="keys.meterAddsDisk"
                  [app]="page.name"
                />
                @if (page.installable) {
                  <p class="verdict">{{ t(keys.pageEnough) }}</p>
                }
              </phx-panel>
              <phx-panel [title]="t(keys.pageFacts)">
                <dl class="facts">
                  <dt>{{ t(keys.pageVersion) }}</dt>
                  <dd>{{ page.version }}</dd>
                  <dt>{{ t(keys.pageLicense) }}</dt>
                  <dd>{{ page.license }}</dd>
                  <dt>{{ t(keys.pageWebsite) }}</dt>
                  <dd>
                    <a [href]="page.website" target="_blank" rel="noopener noreferrer">{{
                      page.websiteText
                    }}</a>
                  </dd>
                </dl>
              </phx-panel>
            </div>
          </div>
        } @else {
          <phx-banner class="unknown" status="warning" [title]="t(keys.unknownApp)" />
        }
      }
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    phx-banner,
    phx-panel,
    panel-app-meter {
      display: block;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .kind {
      color: var(--phx-ink-muted);
    }
    .intro {
      display: flex;
      gap: 16px;
      align-items: center;
      padding: 0 20px;
    }
    .intro p {
      margin: 0;
    }
    .pair {
      display: grid;
      grid-template-columns: minmax(0, 1.6fr) minmax(0, 1fr);
      gap: 16px;
      align-items: start;
    }
    .column {
      display: flex;
      flex-direction: column;
      gap: 16px;
    }
    .gets {
      display: flex;
      flex-direction: column;
      gap: 10px;
      margin: 0;
      padding: 0;
      list-style: none;
    }
    .gets li {
      display: flex;
      gap: 10px;
    }
    .gets phx-icon {
      flex: none;
      color: var(--phx-success);
    }
    dl {
      display: grid;
      grid-template-columns: 170px minmax(0, 1fr);
      gap: 10px 16px;
      margin: 0;
    }
    dt {
      color: var(--phx-ink-muted);
    }
    dd {
      margin: 0;
      overflow-wrap: anywhere;
    }
    dd a {
      color: var(--phx-accent-text);
    }
    panel-app-meter.disk {
      margin-top: 20px;
    }
    .verdict {
      display: flex;
      gap: 8px;
      align-items: center;
      margin: 18px 0 0;
    }
    .verdict::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-success);
      border-radius: var(--phx-radius-full);
    }
    @media (max-width: 900px) {
      .pair {
        grid-template-columns: minmax(0, 1fr);
      }
    }
    @media (max-width: 640px) {
      dl {
        grid-template-columns: minmax(0, 1fr);
        gap: 2px;
      }
      dd {
        margin-bottom: 8px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppsAboutComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly context = injectKeelViewContext();
  protected readonly shelf = inject(AppsShelf);

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  private readonly id = String(this.context.params[APP_PARAM] ?? '');

  private readonly system = signal<SystemInfo | null>(null);
  private readonly offers = signal<AppOffer[]>([]);

  private readonly app = computed(
    () => this.shelf.catalog()?.apps.find((app) => app.id === this.id) ?? null,
  );
  protected readonly title = computed(() => this.app()?.name ?? this.i18n.t(KEYS.title));
  protected readonly named = computed(() => ({ app: appName(this.id) }));
  protected readonly failureText = computed(() => {
    const state = this.shelf.state();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : '';
  });

  protected readonly page = computed<AboutPage | null>(() => {
    const app = this.app();
    return app === null ? null : this.shown(app, this.shelf.catalog()?.containers !== 'missing');
  });

  protected readonly memory = computed<MeterAmounts | null>(() => {
    const app = this.app();
    const memory = this.system()?.memory ?? null;
    if (app === null || memory === null) {
      return null;
    }
    const limits = this.offers().find((offer) => offer.id === app.id)?.limits ?? [];
    let add = limits.length > 0 ? limitOf(limits) : app.memory.limit;
    if (!app.fits && app.reason === 'memory') {
      add = app.memory.least;
    }
    return { capacity: mebibytes(memory.total), used: mebibytes(memory.used), add };
  });

  protected readonly disk = computed<MeterAmounts | null>(() => {
    const app = this.app();
    const disk = dataDisk(this.system()?.disks ?? []);
    if (app === null || disk === null) {
      return null;
    }
    return { capacity: mebibytes(disk.total), used: mebibytes(disk.used), add: app.disk };
  });

  constructor() {
    void this.load();
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.load());
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  async load(): Promise<void> {
    void this.readServer();
    await this.shelf.load();
    if (this.shelf.catalog()?.containers !== 'on') {
      return;
    }
    const { envelope } = await asked<AppOffer[]>(this.client, APP_CATALOG, {});
    if (envelope.ok) {
      this.offers.set(envelope.data);
    }
  }

  install(): void {
    void this.navigation.screen({ screen: HOSTING_INSTALL, params: { [APP_PARAM]: this.id } });
  }

  leave(): void {
    void this.navigation.screen({ screen: HOSTING_CATALOG, params: {} });
  }

  private async readServer(): Promise<void> {
    this.system.set(await readSystem(this.client));
  }

  private shown(app: HostingApp, offered: boolean): AboutPage {
    const named = { app: app.name };
    return {
      id: app.id,
      name: app.name,
      kind: this.t(kindKey(app.id)),
      about: this.t(aboutKey(app.id)),
      nocopy: this.t(KEYS.nocopyText, named),
      installable: app.fits && offered,
      refusal: app.fits ? null : this.refusal(app),
      gets: [
        this.t(KEYS.pageGetsSite, named),
        this.t(KEYS.pageGetsAdmin),
        this.t(KEYS.pageGetsClosed),
        this.t(KEYS.pageGetsStarts),
      ],
      made: [
        { name: this.t(KEYS.pageMadeSite), value: this.t(KEYS.pageMadeSiteText) },
        { name: this.t(KEYS.pageMadeContainers), value: this.t(madeContainersKey(app.id)) },
        { name: this.t(KEYS.pageMadeData), value: this.t(madeDataKey(app.id)) },
        { name: this.t(KEYS.pageMadeOutside), value: this.t(KEYS.pageMadeOutsideText) },
      ],
      version: app.version,
      license: app.license,
      website: app.website,
      websiteText: app.website.replace(/^https?:\/\//, '').replace(/\/$/, ''),
    };
  }

  private refusal(app: HostingApp): string {
    const need = this.t(KEYS.needMemory, { size: sizeText(this.i18n, app.memory.least) });
    if (app.reason !== 'memory') {
      return `${this.t(KEYS.unfitUnknown)} · ${need}`;
    }
    const total = this.system()?.memory?.total;
    const reason =
      total === undefined
        ? this.t(KEYS.offerUnfit)
        : this.t(KEYS.unfitMemory, { size: sizeText(this.i18n, mebibytes(total)) });
    return `${reason} · ${need}`;
  }
}
