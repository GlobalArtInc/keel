import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelEvents, KeelI18n, TASK_GET } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  invalidations,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxIconComponent,
  PhxListTableComponent,
  PhxLoaderComponent,
  PhxPageHeaderComponent,
  PhxTableCellDirective,
  type PhxColumn,
  type PhxRowAction,
  type PhxRowActionEvent,
  type PhxRowEvent,
} from '@globalart/phoenix-ui';
import {
  APP_EVENTS,
  APP_LIST,
  APP_PARAM,
  HOSTING_ABOUT,
  HOSTING_INSTALL,
  HOSTING_SHOW,
  ID_PARAM,
  KEYS,
  LIVE_POLL_MS,
  aboutKey,
  appName,
  kindKey,
  mebibytes,
  sizeText,
  stateView,
  type AppRow,
  type AppRows,
  type Containers,
  type HostingApp,
  type StateTone,
  type SystemInfo,
} from './apps';
import { AppsBusyComponent } from './busy.component';
import { AppsShelf, asked, readSystem } from './gate';
import { AppIconComponent } from './icon.component';

export interface OfferCard {
  id: string;
  name: string;
  kind: string;
  about: string;
  memory: string;
  disk: string;
  unfit: string | null;
  installable: boolean;
}

export interface HereRow {
  id: string;
  app: string;
  name: string;
  domain: string;
  version: string;
  tone: StateTone;
  state: string;
  note: string | null;
}

const PAGE_SIZE = 200;
const DETAILS = 'details';
const MOVING: readonly string[] = ['installing', 'removing'];

@Component({
  selector: 'panel-apps-catalog',
  imports: [
    AppIconComponent,
    AppsBusyComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxIconComponent,
    PhxListTableComponent,
    PhxLoaderComponent,
    PhxPageHeaderComponent,
    PhxTableCellDirective,
  ],
  providers: [AppsShelf],
  template: `
    <phx-page-header compact [title]="t(keys.title)" />
    <p class="lead">{{ t(keys.lead) }}</p>

    @switch (shelf.state().phase) {
      @case ('loading') {
        <div class="loading"><phx-loader [size]="24" /></div>
      }
      @case ('failed') {
        <phx-error [text]="failureText()" [retryLabel]="t(retry)" (retry)="refresh()" />
      }
      @case ('ready') {
        @switch (containers()) {
          @case ('off') {
            <phx-banner class="off" status="info" [title]="t(keys.offTitle)">
              {{ t(keys.offText) }}
              <button
                phxBannerActions
                phxButton
                type="button"
                class="alone"
                [loading]="shelf.enabling()"
                [disabled]="!shelf.enableable()"
                (click)="shelf.enable()"
              >
                {{ t(keys.offAlone) }}
              </button>
            </phx-banner>
          }
          @case ('enabling') {
            <panel-apps-busy [task]="shelf.progress()" />
          }
          @case ('failed') {
            <phx-banner class="failed" status="danger" [title]="t(keys.gateFailed)">
              @if (taskId(); as task) {
                <button
                  phxBannerActions
                  phxButton
                  type="button"
                  class="details"
                  (click)="openTask(task)"
                >
                  {{ t(keys.gateDetails) }}
                </button>
              }
              <button
                phxBannerActions
                phxButton
                type="button"
                class="again"
                [loading]="shelf.enabling()"
                [disabled]="!shelf.enableable()"
                (click)="shelf.enable()"
              >
                {{ t(keys.gateAgain) }}
              </button>
            </phx-banner>
          }
          @case ('missing') {
            <phx-banner class="missing" status="warning" [title]="t(keys.missingTitle)">
              {{ t(keys.missingText) }}
            </phx-banner>
          }
        }

        @if (rowsFailure(); as failure) {
          <phx-error [text]="describe(failure)" [retryLabel]="t(retry)" (retry)="readRows()" />
        }
        @if (here().length > 0) {
          <section class="here">
            <h2>{{ t(keys.here) }}</h2>
            <phx-list-table
              [columns]="columns()"
              [rows]="here()"
              rowKey="id"
              [rowActions]="rowActions()"
              [clickable]="true"
              (rowClick)="openRow($event)"
              (rowAction)="act($event)"
            >
              <ng-template phxTableCell="name" let-row="row">
                @let item = hereOf(row);
                <span class="who" [attr.data-app]="item.app">
                  <panel-app-icon [app]="item.app" size="small" />
                  <span>{{ item.name }}</span>
                </span>
              </ng-template>
              <ng-template phxTableCell="state" let-row="row">
                @let item = hereOf(row);
                <span class="state" [attr.data-tone]="item.tone">{{ item.state }}</span>
                @if (item.note; as note) {
                  <span class="note">{{ note }}</span>
                }
              </ng-template>
            </phx-list-table>
          </section>
          <h2 class="available">{{ t(keys.available) }}</h2>
        }

        <div class="grid">
          @for (card of cards(); track card.id) {
            <article class="offer" [attr.data-app]="card.id">
              <header>
                <panel-app-icon [app]="card.id" />
                <div>
                  <h2 class="name">{{ card.name }}</h2>
                  <span class="kind">{{ card.kind }}</span>
                </div>
              </header>
              <p class="about">{{ card.about }}</p>
              <div class="need">
                <span><phx-icon name="cpu" [size]="16" />{{ card.memory }}</span>
                <span><phx-icon name="hard-drive" [size]="16" />{{ card.disk }}</span>
              </div>
              @if (card.unfit; as unfit) {
                <span class="state unfit" data-tone="danger">{{ unfit }}</span>
              }
              <div class="buttons">
                <button
                  phxButton="primary"
                  type="button"
                  class="install"
                  [disabled]="!card.installable"
                  (click)="open(installScreen, card.id)"
                >
                  {{ t(keys.install) }}
                </button>
                <button phxButton type="button" class="more" (click)="open(aboutScreen, card.id)">
                  {{ t(keys.more) }}
                </button>
              </div>
            </article>
          }
        </div>
        <p class="foot">{{ t(keys.foot) }}</p>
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
    panel-apps-busy {
      display: block;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .lead,
    .foot {
      margin: 0;
      padding: 0 20px;
      color: var(--phx-ink-muted);
    }
    h2 {
      margin: 0 0 12px;
      padding: 0 20px;
      font: var(--phx-heading-18);
    }
    h2.available {
      margin: 8px 0 0;
    }
    .who {
      display: inline-flex;
      gap: 10px;
      align-items: center;
    }
    .state {
      display: inline-flex;
      gap: 8px;
      align-items: center;
    }
    .state::before {
      flex: none;
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .state[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .state[data-tone='info']::before {
      background-color: var(--phx-info);
    }
    .state[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .note {
      display: block;
      color: var(--phx-ink-muted);
    }
    .grid {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: 16px;
    }
    .offer {
      display: flex;
      flex-direction: column;
      gap: 12px;
      align-items: flex-start;
      padding: 20px;
      background-color: var(--phx-surface);
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-large);
    }
    .offer header {
      display: flex;
      gap: 12px;
      align-items: center;
    }
    h2.name {
      margin: 0;
      padding: 0;
    }
    .kind,
    .need {
      color: var(--phx-ink-muted);
    }
    .about {
      flex: 1;
      margin: 0;
    }
    .need {
      display: flex;
      flex-wrap: wrap;
      gap: 4px 16px;
    }
    .need span {
      display: inline-flex;
      gap: 6px;
      align-items: center;
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    @media (max-width: 900px) {
      .grid {
        grid-template-columns: repeat(2, minmax(0, 1fr));
      }
    }
    @media (max-width: 640px) {
      .grid {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppsCatalogComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  protected readonly shelf = inject(AppsShelf);

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly installScreen = HOSTING_INSTALL;
  protected readonly aboutScreen = HOSTING_ABOUT;

  private reading = 0;
  private gone = false;
  private timer: ReturnType<typeof setTimeout> | null = null;

  private readonly rows = signal<AppRow[]>([]);
  private readonly system = signal<SystemInfo | null>(null);
  protected readonly rowsFailure = signal<CallError | null>(null);

  protected readonly containers = computed<Containers | null>(
    () => this.shelf.catalog()?.containers ?? null,
  );
  protected readonly taskId = computed(() => this.shelf.catalog()?.task?.id ?? null);
  protected readonly failureText = computed(() => {
    const state = this.shelf.state();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : '';
  });

  protected readonly cards = computed(() => {
    const catalog = this.shelf.catalog();
    return (catalog?.apps ?? []).map((app) => this.card(app, catalog?.containers !== 'missing'));
  });

  protected readonly here = computed<HereRow[]>(() =>
    this.rows().map((row) => {
      const view = stateView(row);
      return {
        id: row.id,
        app: row.app,
        name: appName(row.app),
        domain: row.domain,
        version: row.version,
        tone: view.tone,
        state: this.i18n.t(view.word),
        note: view.note === null ? null : this.i18n.t(view.note.key, view.note.params),
      };
    }),
  );

  protected readonly columns = computed<PhxColumn<HereRow>[]>(() => [
    { key: 'name', label: this.t(KEYS.columnApp), primary: true },
    { key: 'domain', label: this.t(KEYS.columnAddress) },
    { key: 'state', label: this.t(KEYS.columnState) },
    { key: 'version', label: this.t(KEYS.columnVersion) },
  ]);

  protected readonly rowActions = computed<PhxRowAction<HereRow>[]>(() => [
    { id: DETAILS, label: this.t(KEYS.more) },
  ]);

  constructor() {
    void this.refresh();
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.refresh());
    invalidations(inject(KeelEvents).dataInvalidate$, () => [APP_EVENTS])
      .pipe(takeUntilDestroyed())
      .subscribe(() => void this.readRows());
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.stop();
    });
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  async refresh(): Promise<void> {
    await this.shelf.load();
    if (this.gone) {
      return;
    }
    const catalog = this.shelf.catalog();
    if (catalog?.apps.some((app) => !app.fits && app.reason === 'memory')) {
      void this.readServer();
    }
    await this.readRows();
  }

  async readRows(): Promise<void> {
    this.stop();
    if (this.gone || this.containers() !== 'on') {
      return;
    }
    const reading = ++this.reading;
    const found: AppRow[] = [];
    let page = 1;
    let more = true;
    while (more) {
      const { envelope, silent } = await asked<AppRows>(this.client, APP_LIST, {
        page,
        pageSize: PAGE_SIZE,
      });
      if (this.gone || reading !== this.reading) {
        return;
      }
      if (!envelope.ok) {
        if (silent && this.rows().length > 0) {
          this.again();
        } else {
          this.rowsFailure.set(envelope.error);
        }
        return;
      }
      found.push(...envelope.data.data);
      more = envelope.data.data.length > 0 && found.length < envelope.data.total;
      page += 1;
    }
    this.rowsFailure.set(null);
    this.rows.set(found);
    if (found.some((row) => MOVING.includes(row.state))) {
      this.again();
    }
  }

  hereOf(row: unknown): HereRow {
    return row as HereRow;
  }

  open(screen: string, app: string): void {
    void this.navigation.screen({ screen, params: { [APP_PARAM]: app } });
  }

  openRow(event: PhxRowEvent<HereRow>): void {
    this.show(event.row.id);
  }

  act(event: PhxRowActionEvent<HereRow>): void {
    this.show(event.row.id);
  }

  openTask(id: string): void {
    void this.navigation.screen({ screen: TASK_GET, params: { id } });
  }

  private show(id: string): void {
    void this.navigation.screen({ screen: HOSTING_SHOW, params: { [ID_PARAM]: id } });
  }

  private async readServer(): Promise<void> {
    const system = await readSystem(this.client);
    if (!this.gone) {
      this.system.set(system);
    }
  }

  private again(): void {
    this.timer = setTimeout(() => {
      if (document.visibilityState === 'hidden') {
        this.again();
      } else {
        void this.readRows();
      }
    }, LIVE_POLL_MS);
  }

  private stop(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private card(app: HostingApp, offered: boolean): OfferCard {
    return {
      id: app.id,
      name: app.name,
      kind: this.t(kindKey(app.id)),
      about: this.t(aboutKey(app.id)),
      memory: this.t(KEYS.needMemory, { size: sizeText(this.i18n, app.memory.least) }),
      disk: this.t(KEYS.needDisk, { size: sizeText(this.i18n, app.disk) }),
      unfit: app.fits ? null : this.unfit(app),
      installable: app.fits && offered,
    };
  }

  private unfit(app: HostingApp): string {
    if (app.reason !== 'memory') {
      return this.t(KEYS.unfitUnknown);
    }
    const total = this.system()?.memory?.total;
    return total === undefined
      ? this.t(KEYS.offerUnfit)
      : this.t(KEYS.unfitMemory, { size: sizeText(this.i18n, mebibytes(total)) });
  }
}
