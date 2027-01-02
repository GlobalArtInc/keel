import {
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  effect,
  inject,
  NgZone,
  signal,
  viewChildren,
} from '@angular/core';
import {
  CdkDropList,
  CdkDropListGroup,
  moveItemInArray,
  transferArrayItem,
  type CdkDragDrop,
} from '@angular/cdk/drag-drop';
import { BreakpointObserver } from '@angular/cdk/layout';
import { toSignal } from '@angular/core/rxjs-interop';
import { Router } from '@angular/router';
import { KeelBoot, KeelI18n, PROBLEM_LIST } from '@globalart/keel/client';
import type {
  BootShortcut,
  BootWidget,
  CallError,
  HomeOffer,
  HomeQuery,
} from '@globalart/keel/meta';
import { lookup } from '@globalart/keel/meta';
import {
  RETRY_KEY,
  SCREEN_PATH,
  describeError,
  objectRows,
  type CompactData,
} from '@globalart/keel/renderer';
import {
  PhxErrorComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxSkeletonComponent,
  PhxTextButtonComponent,
  PhxWidgetCardComponent,
  PhxWidgetGridComponent,
} from '@globalart/phoenix-ui';
import { KeelNotFoundComponent } from '../not-found';
import { plainClick } from '../layout/layout.component';
import { defer, from, map, of, switchMap, type Observable } from 'rxjs';
import type { ChartRange, ChartReading } from './chart';
import { KeelHomeChartComponent } from './chart.component';
import { ASIDE, FLOW, MAIN, columnsOf, type CardColumn } from './columns';
import {
  KeelDashboard,
  errorOf,
  type CardNames,
  type HomeReading,
  type StatReading,
  type WidgetBody,
  type WidgetState,
} from './dashboard';
import { HomeFlights } from './flights';
import {
  placed,
  refreshOf,
  reordered,
  withCollapsed,
  withEveryWidgetShown,
  withHidden,
  withTileHidden,
} from './layout';
import { KeelHomeListComponent, DEFAULT_WIDGET_LIMIT, limitOf } from './list.component';
import { KeelHomeOfferComponent } from './offer.component';
import { KeelHomePropsComponent } from './props.component';
import { startRefresh } from './refresh';
import { KeelHomeSettingsComponent, type ToggleChoice } from './settings.component';
import { KeelHomeStatComponent } from './stat.component';
import { KeelHomeTilesComponent } from './tiles.component';

export const HOME_OPEN_KEY = 'keel.shell.home.open';
export const HOME_TITLE_KEY = 'keel.shell.home.title';
const HOME_EMPTY_KEY = 'keel.shell.home.empty';
const HOME_TILES_EMPTY_KEY = 'keel.shell.home.tiles_empty';
const HOME_HIDE_KEY = 'keel.shell.home.hide';
const HOME_DRAG_KEY = 'keel.shell.home.drag';
const HOME_SPARKLINE_KEY = 'keel.shell.home.sparkline';
const HOME_UNIT_PREFIX = 'keel.shell.home.unit.';
const COUNT_UNIT = 'count';
const PROPS_SKELETON_HEIGHT = 168;
const CHART_SKELETON_HEIGHT = 217;
const LIST_HEAD_HEIGHT = 32;
const LIST_ROW_HEIGHT = 36;
export const HOME_COLUMNS = 2;
const NARROW_QUERY = '(max-width: 959px)';
const CARD_KEY = 'card:';
const BADGE_KEY = 'badge:';
const LOADING: WidgetState = { phase: 'loading' };

export { DEFAULT_WIDGET_LIMIT, limitOf };

export interface OfferCard {
  widget: BootWidget;
  offer: HomeOffer;
}

export interface LayoutPatch {
  widgets?: readonly BootWidget[];
  tiles?: readonly BootShortcut[];
  refresh?: number;
  aside?: boolean;
}

@Component({
  selector: 'keel-home',
  imports: [
    CdkDropListGroup,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxErrorComponent,
    PhxWidgetGridComponent,
    PhxWidgetCardComponent,
    PhxTextButtonComponent,
    PhxSkeletonComponent,
    KeelNotFoundComponent,
    KeelHomeOfferComponent,
    KeelHomeTilesComponent,
    KeelHomeStatComponent,
    KeelHomePropsComponent,
    KeelHomeListComponent,
    KeelHomeChartComponent,
    KeelHomeSettingsComponent,
  ],
  template: `
    @if (widgets().length === 0 && tiles().length === 0) {
      <keel-not-found />
    } @else {
      <phx-page-header compact [title]="title()">
        <keel-home-settings
          phxActions
          [refresh]="refresh()"
          [tiles]="tileChoices()"
          [cards]="cardChoices()"
          (chooseRefresh)="chooseRefresh($event)"
          (toggleTile)="toggleTile($event)"
          (toggleCard)="toggleCard($event)"
          (restoreCards)="restoreCards()"
        />
      </phx-page-header>
      @for (card of offers(); track card.widget.func) {
        @defer (on immediate) {
          <keel-home-offer
            [attr.data-widget-func]="card.widget.func"
            data-widget-kind="offer"
            [title]="titleOf(card.widget)"
            [offer]="card.offer"
            [moreUrl]="urlOf(card.widget)"
            [hideLabel]="hideLabel()"
            (more)="open($event, card.widget)"
            (hide)="toggleCard(card.widget.func)"
          />
        }
      }
      @if (tiles().length > 0) {
        @if (shownTiles().length > 0) {
          <keel-home-tiles class="tiles" [tiles]="shownTiles()" [badges]="badges()" />
        } @else {
          <p class="empty" data-empty="tiles">{{ tilesEmptyLabel() }}</p>
        }
      }
      @if (failureText(); as text) {
        <phx-panel data-home-failure>
          <phx-error [text]="text" [retryLabel]="retryLabel()" (retry)="load()" />
        </phx-panel>
      }
      @if (failure() === null && stats().length > 0) {
        <div class="stats">
          @for (widget of stats(); track widget.func) {
            @let state = stateOf(widget);
            <keel-home-stat
              [attr.data-widget-func]="widget.func"
              data-widget-kind="stat"
              [title]="titleOf(widget)"
              [stat]="statOf(state)"
              [error]="failureOf(state)"
              [unit]="unitTextOf(state)"
              [locale]="locale()"
              [sparklineLabel]="sparklineLabel()"
              [retryLabel]="retryLabel()"
              (retry)="reload(widget)"
            />
          }
        </div>
      }
      @if (failure() === null && cards().length > 0) {
        <div class="board" cdkDropListGroup [class.board_split]="columnList().length > 1">
          @for (column of columnList(); track column.id) {
            <phx-widget-grid
              class="cards"
              [class.cards_flow]="column.id === flow"
              [attr.data-column]="column.id"
              [columns]="column.id === flow ? columns : 1"
              [order]="orderOf(column)"
            >
              @for (widget of column.cards; track widget.func) {
                @let state = stateOf(widget);
                @let failure = failureOf(state);
                <phx-widget-card
                  [id]="widget.func"
                  [title]="titleOf(widget)"
                  collapsible
                  [collapsed]="widget.collapsed === true"
                  (collapsedChange)="collapse(widget, $event)"
                  [loading]="busy().has(widget.func)"
                  [error]="failure"
                  [refreshable]="failure !== null"
                  [retryLabel]="retryLabel()"
                  [dragLabel]="dragLabel()"
                  [attr.data-widget-func]="widget.func"
                  [attr.data-widget-kind]="widget.kind"
                  (refresh)="reload(widget)"
                >
                  @if (state.phase === 'ready') {
                    @switch (state.body.kind) {
                      @case ('props') {
                        <keel-home-props
                          [descriptor]="state.descriptor"
                          [data]="propsOf(state.body)"
                          [stacked]="widget.stacked === true"
                          (done)="reload(widget)"
                        />
                      }
                      @case ('list') {
                        <keel-home-list
                          [descriptor]="state.descriptor"
                          [widget]="widget"
                          [data]="listOf(state.body)"
                          (stale)="reload(widget)"
                        />
                      }
                      @case ('chart') {
                        @if (chartOf(state.body); as chart) {
                          @defer (on immediate) {
                            <keel-home-chart
                              [chart]="chart"
                              [locale]="locale()"
                              (rangeChange)="pickRange(widget, $event)"
                            />
                          }
                        }
                      }
                    }
                  } @else if (state.phase === 'loading') {
                    <phx-skeleton [height]="skeletonHeight(widget)" />
                  }
                  @if (state.phase === 'ready' && opensScreen(widget)) {
                    <a
                      phxWidgetFooter
                      phxTextButton="link"
                      class="open"
                      [href]="urlOf(widget)"
                      (click)="open($event, widget)"
                    >
                      {{ openLabel(widget) }}
                    </a>
                  }
                </phx-widget-card>
              }
            </phx-widget-grid>
          }
        </div>
      } @else if (failure() === null && stats().length === 0 && offers().length === 0 && carded()) {
        <p class="empty" data-empty="cards">{{ emptyLabel() }}</p>
      }
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 12px;
      min-height: 0;
    }
    .empty {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .stats {
      display: grid;
      grid-template-columns: repeat(4, minmax(0, 1fr));
      gap: 12px;
    }
    .board {
      display: block;
    }
    .board_split {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 12px;
      align-items: start;
    }
    .cards {
      gap: 12px;
      min-width: 0;
    }
    .cards_flow {
      display: block;
      column-count: 2;
      column-gap: 12px;
    }
    .cards ::ng-deep phx-widget-card > .header .handle {
      opacity: 1;
    }
    .cards > phx-widget-card {
      padding: 6px 16px 0;
      break-inside: avoid;
    }
    .cards_flow > phx-widget-card {
      margin-bottom: 12px;
    }
    .cards ::ng-deep phx-widget-card > .header {
      min-height: 44px;
    }
    .cards ::ng-deep phx-widget-card .content {
      min-height: 0;
    }
    .open {
      display: inline-block;
      height: 20px;
      margin: -4px 0 12px;
      padding: 0;
      font: var(--phx-text-14);
      line-height: 20px;
    }
    @media (max-width: 959px) {
      .stats {
        grid-template-columns: repeat(2, minmax(0, 1fr));
      }
      .cards_flow {
        column-count: 1;
      }
      .board_split {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  host: {
    '[attr.data-widgets]': 'cards().length + stats().length',
    '[attr.data-order]': 'order().join(" ")',
    '[attr.data-refresh]': 'refresh()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeComponent {
  private readonly boot = inject(KeelBoot);
  private readonly dashboard = inject(KeelDashboard);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly zone = inject(NgZone);

  protected readonly columns = HOME_COLUMNS;
  protected readonly flow = FLOW;
  readonly widgets = signal<readonly BootWidget[]>(this.boot.payload()?.dashboard ?? []);
  readonly tiles = signal<readonly BootShortcut[]>(this.boot.payload()?.shortcuts ?? []);
  readonly refresh = signal(refreshOf(this.boot.payload()?.dashboard_refresh));

  private readonly states = signal<ReadonlyMap<string, WidgetState>>(new Map());
  private readonly names = signal<ReadonlyMap<string, CardNames>>(new Map());
  private readonly ranges = signal<ReadonlyMap<string, ChartRange>>(new Map());
  protected readonly failure = signal<CallError | null>(null);
  private readonly flights = new HomeFlights();
  private readonly revealing = new Map<string, Promise<boolean>>();
  protected readonly busy = signal<ReadonlySet<string>>(new Set());
  protected readonly badges = signal<ReadonlyMap<string, string>>(new Map());
  private readonly drops = viewChildren(PhxWidgetGridComponent, { read: CdkDropList });
  private readonly custom = signal((this.boot.payload()?.dashboard_aside ?? null) !== null);

  readonly visible = computed(() => this.widgets().filter((widget) => widget.hidden !== true));
  readonly hidden = computed(() => this.widgets().filter((widget) => widget.hidden === true));
  protected readonly stats = computed(() =>
    this.visible().filter((widget) => widget.kind === 'stat'),
  );
  protected readonly cards = computed(() =>
    this.visible().filter(
      (widget) => widget.kind !== 'stat' && widget.kind !== 'offer' && !this.vacant(widget),
    ),
  );
  protected readonly offers = computed<OfferCard[]>(() =>
    this.visible().flatMap((widget) => {
      const state = this.stateOf(widget);
      return state.phase === 'ready' &&
        state.body.kind === 'offer' &&
        state.body.offer.items.length > 0
        ? [{ widget, offer: state.body.offer }]
        : [];
    }),
  );
  protected readonly carded = computed(() =>
    this.widgets().some((widget) => widget.kind !== 'offer'),
  );
  protected readonly order = computed(() => this.cards().map((widget) => widget.func));
  private readonly narrow = toSignal(
    inject(BreakpointObserver)
      .observe(NARROW_QUERY)
      .pipe(map((state) => state.matches)),
    { initialValue: false },
  );
  protected readonly columnList = computed<CardColumn[]>(() =>
    columnsOf(this.cards(), { narrow: this.narrow(), first: this.firstCard() }),
  );
  private readonly firstCard = computed(() =>
    (this.boot.payload()?.problems?.open ?? 0) > 0 ? PROBLEM_LIST : null,
  );
  protected readonly shownTiles = computed(() =>
    this.tiles().filter((tile) => tile.hidden !== true),
  );
  protected readonly tileChoices = computed<ToggleChoice[]>(() =>
    this.tiles().map((tile) => ({
      id: tile.screen,
      label: this.i18n.t(tile.label),
      shown: tile.hidden !== true,
    })),
  );
  protected readonly cardChoices = computed<ToggleChoice[]>(() =>
    this.widgets()
      .filter((widget) => !this.emptyOffer(widget))
      .map((widget) => ({
        id: widget.func,
        label: this.titleOf(widget),
        shown: widget.hidden !== true,
      })),
  );

  protected readonly title = computed(() => this.i18n.t(HOME_TITLE_KEY));
  protected readonly emptyLabel = computed(() => this.i18n.t(HOME_EMPTY_KEY));
  protected readonly tilesEmptyLabel = computed(() => this.i18n.t(HOME_TILES_EMPTY_KEY));
  protected readonly dragLabel = computed(() => this.i18n.t(HOME_DRAG_KEY));
  protected readonly sparklineLabel = computed(() => this.i18n.t(HOME_SPARKLINE_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly hideLabel = computed(() => this.i18n.t(HOME_HIDE_KEY));
  protected readonly locale = computed(() => this.i18n.lang() ?? undefined);
  protected readonly failureText = computed(() => {
    const error = this.failure();
    return error === null ? null : describeError(this.i18n, error);
  });

  constructor() {
    this.load();
    inject(DestroyRef).onDestroy(() => this.flights.stop());
    effect((onCleanup) => {
      const subscriptions = this.drops().map((list) =>
        list.dropped.subscribe((event) => this.drop(list, event)),
      );
      onCleanup(() => subscriptions.forEach((subscription) => subscription.unsubscribe()));
    });
    effect((onCleanup) => {
      const seconds = this.refresh();
      const clock = this.zone.runOutsideAngular(() =>
        startRefresh(seconds, { run: () => this.zone.run(() => this.refreshAll()) }),
      );
      onCleanup(() => clock.stop());
    });
  }

  private vacant(widget: BootWidget): boolean {
    const state = this.stateOf(widget);
    if (state.phase !== 'ready' || state.body.kind !== 'props') {
      return false;
    }
    const rows = objectRows(state.descriptor, state.body.data);
    return rows.length > 0 && rows.every((row) => row.value.kind === 'empty');
  }

  private emptyOffer(widget: BootWidget): boolean {
    const state = this.stateOf(widget);
    return (
      state.phase === 'ready' && state.body.kind === 'offer' && state.body.offer.items.length === 0
    );
  }

  protected orderOf(column: CardColumn): string[] {
    return column.cards.map((widget) => widget.func);
  }

  protected stateOf(widget: BootWidget): WidgetState {
    return this.states().get(widget.func) ?? LOADING;
  }

  protected titleOf(widget: BootWidget): string {
    const key = widget.title ?? this.names().get(widget.func)?.title ?? null;
    return key === null ? widget.func : this.i18n.t(key);
  }

  protected statOf(state: WidgetState): StatReading | null {
    return state.phase === 'ready' && state.body.kind === 'stat' ? state.body.stat : null;
  }

  protected chartOf(body: WidgetBody): ChartReading | null {
    return body.kind === 'chart' ? body.chart : null;
  }

  protected propsOf(body: WidgetBody): unknown {
    return body.kind === 'props' ? body.data : null;
  }

  protected listOf(body: WidgetBody): CompactData {
    if (body.kind !== 'list') {
      throw new TypeError(`a ${body.kind} body has no list`);
    }
    return body.list;
  }

  protected failureOf(state: WidgetState): string | null {
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  }

  protected unitTextOf(state: WidgetState): string {
    const stat = this.statOf(state);
    if (stat === null || stat.unit === COUNT_UNIT) {
      return '';
    }
    return lookup(this.i18n.messages(), `${HOME_UNIT_PREFIX}${stat.unit}`) ?? stat.unit;
  }

  protected skeletonHeight(widget: BootWidget): number {
    switch (widget.kind) {
      case 'chart':
        return CHART_SKELETON_HEIGHT;
      case 'list':
        return LIST_HEAD_HEIGHT + limitOf(widget) * LIST_ROW_HEIGHT;
      default:
        return PROPS_SKELETON_HEIGHT;
    }
  }

  protected opensScreen(widget: BootWidget): boolean {
    return widget.kind === 'list' || widget.kind === 'props';
  }

  protected openLabel(widget: BootWidget): string {
    const target = this.names().get(widget.func)?.target ?? null;
    const title = target === null ? widget.func : this.i18n.t(target);
    return this.i18n.t(HOME_OPEN_KEY, { title });
  }

  protected urlOf(widget: BootWidget): string {
    return `/${SCREEN_PATH}/${widget.screen ?? widget.func}`;
  }

  protected open(event: MouseEvent, widget: BootWidget): void {
    if (!plainClick(event)) {
      return;
    }
    event.preventDefault();
    void this.router.navigateByUrl(this.urlOf(widget));
  }

  protected load(): void {
    this.failure.set(null);
    const funcs = this.widgets().map((widget) => widget.func);
    const screens = this.badgeScreens();
    if (funcs.length === 0 && screens.length === 0) {
      return;
    }
    void this.ask(
      funcs,
      screens,
      this.dashboard.read({}),
      (error) => this.failure.set(errorOf(error)),
      (late) => void this.fetch(late),
    );
  }

  protected reload(widget: BootWidget): Promise<void> {
    if (this.revealing.has(widget.func)) {
      return Promise.resolve();
    }
    return this.fetch([widget.func]);
  }

  protected pickRange(widget: BootWidget, range: ChartRange): void {
    this.ranges.update((ranges) => new Map(ranges).set(widget.func, range));
    this.busy.update((busy) => new Set(busy).add(widget.func));
    void this.reload(widget);
  }

  private drop(list: CdkDropList, event: Partial<CdkDragDrop<unknown>>): void {
    const target = this.columnList().find((column) => column.id === columnIdOf(list));
    if (target === undefined) {
      return;
    }
    const previous = event.previousContainer;
    const source =
      previous === undefined || previous === event.container
        ? target
        : this.columnList().find((column) => column.id === columnIdOf(previous));
    const from = event.previousIndex ?? 0;
    const to = event.currentIndex ?? 0;
    if (source === undefined) {
      return;
    }
    if (source === target) {
      if (from !== to) {
        const order = this.orderOf(target);
        moveItemInArray(order, from, to);
        void this.change({ widgets: reordered(this.widgets(), order) });
      }
      return;
    }
    const moved = this.orderOf(source);
    const received = this.orderOf(target);
    transferArrayItem(moved, received, from, to);
    const main = target.id === MAIN ? received : moved;
    const aside = target.id === ASIDE ? received : moved;
    void this.change({ widgets: placed(this.widgets(), main, aside), aside: true });
  }

  protected collapse(widget: BootWidget, collapsed: boolean): void {
    if ((widget.collapsed === true) !== collapsed) {
      void this.change({ widgets: withCollapsed(this.widgets(), widget.func, collapsed) });
    }
  }

  protected chooseRefresh(seconds: number): void {
    void this.change({ refresh: seconds });
  }

  protected toggleTile(screen: string): void {
    const tile = this.tiles().find((item) => item.screen === screen);
    if (tile === undefined) {
      return;
    }
    const hide = tile.hidden !== true;
    const saved = this.change({ tiles: withTileHidden(this.tiles(), screen, hide) });
    if (!hide && (tile.badge ?? null) !== null) {
      this.reveal([], [screen], saved);
    }
  }

  protected toggleCard(func: string): void {
    const widget = this.widgets().find((item) => item.func === func);
    if (widget === undefined) {
      return;
    }
    const hide = widget.hidden !== true;
    const saved = this.change({ widgets: withHidden(this.widgets(), func, hide) });
    if (!hide) {
      this.reveal([func], [], saved);
    }
  }

  protected restoreCards(): void {
    const funcs = this.hidden().map((widget) => widget.func);
    const saved = this.change({ widgets: withEveryWidgetShown(this.widgets()) });
    if (funcs.length > 0) {
      this.reveal(funcs, [], saved);
    }
  }

  private change(patch: LayoutPatch): Promise<boolean> {
    if (patch.aside === true) {
      this.custom.set(true);
    }
    if (patch.widgets !== undefined) {
      this.widgets.set(patch.widgets);
    }
    if (patch.tiles !== undefined) {
      this.tiles.set(patch.tiles);
    }
    if (patch.refresh !== undefined) {
      this.refresh.set(patch.refresh);
    }
    return this.dashboard.save({
      widgets: this.widgets(),
      tiles: this.tiles(),
      refresh: this.refresh(),
      aside: this.custom(),
    });
  }

  private reveal(
    funcs: readonly string[],
    screens: readonly string[],
    saved: Promise<boolean>,
  ): void {
    for (const func of funcs) {
      this.revealing.set(func, saved);
    }
    const settled = saved.finally(() => {
      for (const func of funcs) {
        if (this.revealing.get(func) === saved) {
          this.revealing.delete(func);
        }
      }
    });
    const source = from(settled).pipe(
      switchMap((stored) => (stored ? this.request(funcs, screens) : of(null))),
    );
    void this.ask(funcs, screens, source, (error, owned) => this.fail(owned, error));
  }

  private request(
    funcs: readonly string[],
    screens: readonly string[] = [],
  ): Observable<HomeReading> {
    return defer(() => this.dashboard.read(this.queryOf(funcs, screens)));
  }

  private queryOf(funcs: readonly string[], screens: readonly string[]): HomeQuery {
    const ranges = funcs.flatMap((func) => {
      const range = this.ranges().get(func);
      return range === undefined ? [] : [[func, range] as const];
    });
    return {
      only: [...new Set([...funcs, ...screens])],
      ...(ranges.length === 0 ? {} : { ranges: Object.fromEntries(ranges) }),
      descriptors: false,
      wait: true,
    };
  }

  private fetch(funcs: readonly string[]): Promise<void> {
    return this.ask(funcs, [], this.request(funcs), (error, owned) => this.fail(owned, error));
  }

  private async ask(
    funcs: readonly string[],
    screens: readonly string[],
    source: Observable<HomeReading | null>,
    failed: (error: unknown, funcs: readonly string[]) => void,
    late: (funcs: readonly string[]) => void = () => undefined,
  ): Promise<void> {
    const keys = [
      ...funcs.map((func) => `${CARD_KEY}${func}`),
      ...screens.map((screen) => `${BADGE_KEY}${screen}`),
    ];
    await this.flights.start(keys, source, {
      answered: (reading, owned) => {
        if (reading === null) {
          this.hide(namedBy(owned, CARD_KEY));
          return;
        }
        const pending = this.receive(reading, namedBy(owned, CARD_KEY), namedBy(owned, BADGE_KEY));
        if (pending.length > 0) {
          late(pending);
        }
      },
      failed: (error, owned) => failed(error, namedBy(owned, CARD_KEY)),
    });
    this.settleBusy(funcs);
  }

  private receive(
    reading: HomeReading,
    funcs: readonly string[],
    screens: readonly string[],
  ): string[] {
    const states = new Map(this.states());
    const names = new Map(this.names());
    const late: string[] = [];
    const withheld: string[] = [];
    for (const func of funcs) {
      const card = reading.cards.get(func);
      if (card === undefined) {
        states.set(func, { phase: 'failed', error: missing(func) });
        continue;
      }
      names.set(func, { title: card.title, target: card.target });
      if (card.state.phase === 'late') {
        late.push(func);
      } else if (card.state.phase === 'hidden') {
        withheld.push(func);
      } else {
        states.set(func, card.state);
      }
    }
    this.states.set(states);
    this.names.set(names);
    this.badges.update((badges) => {
      const next = new Map(badges);
      for (const screen of screens) {
        const text = reading.badges.get(screen);
        if (text === undefined) {
          next.delete(screen);
        } else {
          next.set(screen, text);
        }
      }
      return next;
    });
    this.hide(withheld);
    return late;
  }

  private hide(funcs: readonly string[]): void {
    this.widgets.update((widgets) =>
      funcs.reduce((next, func) => withHidden(next, func, true), widgets),
    );
  }

  private fail(funcs: readonly string[], error: unknown): void {
    const failed: WidgetState = { phase: 'failed', error: errorOf(error) };
    this.states.update(
      (states) => new Map([...states, ...funcs.map((func) => [func, failed] as const)]),
    );
  }

  private settleBusy(funcs: readonly string[]): void {
    this.busy.update(
      (busy) =>
        new Set(
          [...busy].filter(
            (func) => !funcs.includes(func) || this.flights.holds(`${CARD_KEY}${func}`),
          ),
        ),
    );
  }

  private badgeScreens(): string[] {
    return this.shownTiles()
      .filter((tile) => (tile.badge ?? null) !== null)
      .map((tile) => tile.screen);
  }

  private refreshAll(): Promise<void> {
    if (this.failure() !== null) {
      return Promise.resolve();
    }
    const funcs = this.visible()
      .map((widget) => widget.func)
      .filter((func) => !this.flights.holds(`${CARD_KEY}${func}`));
    const screens = this.badgeScreens();
    if (funcs.length === 0 && screens.length === 0) {
      return Promise.resolve();
    }
    return this.ask(funcs, screens, this.request(funcs, screens), () => undefined);
  }
}

function columnIdOf(list: Pick<CdkDropList, 'element'>): string | null {
  return list.element.nativeElement.getAttribute('data-column');
}

function namedBy(keys: ReadonlySet<string>, prefix: string): string[] {
  return [...keys].filter((key) => key.startsWith(prefix)).map((key) => key.slice(prefix.length));
}

function missing(func: string): CallError {
  return {
    code: 'not_found',
    key: 'keel.error.function_not_found',
    params: { function: func },
  };
}
