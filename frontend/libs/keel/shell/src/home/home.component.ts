import {
  ChangeDetectionStrategy,
  Component,
  computed,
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
import type { BootShortcut, BootWidget, CallError } from '@globalart/keel/meta';
import { lookup } from '@globalart/keel/meta';
import { RETRY_KEY, SCREEN_PATH, describeError, objectRows } from '@globalart/keel/renderer';
import {
  PhxPageHeaderComponent,
  PhxSkeletonComponent,
  PhxTextButtonComponent,
  PhxWidgetCardComponent,
  PhxWidgetGridComponent,
} from '@globalart/phoenix-ui';
import { KeelNotFoundComponent } from '../not-found';
import { plainClick } from '../layout/layout.component';
import { map } from 'rxjs';
import { DEFAULT_RANGE, type ChartRange, type ChartReading } from './chart';
import { KeelHomeChartComponent } from './chart.component';
import { ASIDE, FLOW, MAIN, columnsOf, type CardColumn } from './columns';
import { KeelDashboard, type StatReading, type WidgetBody, type WidgetState } from './dashboard';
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
import { KeelHomePropsComponent } from './props.component';
import { startRefresh } from './refresh';
import { KeelHomeSettingsComponent, type ToggleChoice } from './settings.component';
import { KeelHomeStatComponent } from './stat.component';
import { KeelHomeTilesComponent } from './tiles.component';

export const HOME_OPEN_KEY = 'keel.shell.home.open';
export const HOME_TITLE_KEY = 'keel.shell.home.title';
const HOME_EMPTY_KEY = 'keel.shell.home.empty';
const HOME_TILES_EMPTY_KEY = 'keel.shell.home.tiles_empty';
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

export { DEFAULT_WIDGET_LIMIT, limitOf };

@Component({
  selector: 'keel-home',
  imports: [
    CdkDropListGroup,
    PhxPageHeaderComponent,
    PhxWidgetGridComponent,
    PhxWidgetCardComponent,
    PhxTextButtonComponent,
    PhxSkeletonComponent,
    KeelNotFoundComponent,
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
      <phx-page-header [title]="title()">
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
      @if (tiles().length > 0) {
        @if (shownTiles().length > 0) {
          <keel-home-tiles class="tiles" [tiles]="shownTiles()" [badges]="badges()" />
        } @else {
          <p class="empty" data-empty="tiles">{{ tilesEmptyLabel() }}</p>
        }
      }
      @if (stats().length > 0) {
        <div class="stats">
          @for (widget of stats(); track widget.func) {
            @let state = stateOf(widget);
            <keel-home-stat
              [attr.data-widget-func]="widget.func"
              data-widget-kind="stat"
              [title]="titleOf(state)"
              [stat]="statOf(state)"
              [error]="failureOf(widget, state)"
              [unit]="unitTextOf(state)"
              [locale]="locale()"
              [sparklineLabel]="sparklineLabel()"
              [retryLabel]="retryLabel()"
              (retry)="reload(widget)"
            />
          }
        </div>
      }
      @if (cards().length > 0) {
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
                @let failure = failureOf(widget, state);
                <phx-widget-card
                  [id]="widget.func"
                  [title]="titleOf(state)"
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
                  (refresh)="retry(widget)"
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
                          (failure)="listFailed(widget, $event)"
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
                      {{ openLabel(state) }}
                    </a>
                  }
                </phx-widget-card>
              }
            </phx-widget-grid>
          }
        </div>
      } @else if (stats().length === 0 && widgets().length > 0) {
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
  private readonly ranges = signal<ReadonlyMap<string, ChartRange>>(new Map());
  private readonly failures = signal<ReadonlyMap<string, CallError>>(new Map());
  protected readonly busy = signal<ReadonlySet<string>>(new Set());
  protected readonly badges = signal<ReadonlyMap<string, string>>(new Map());
  private readonly lists = viewChildren(KeelHomeListComponent);
  private readonly drops = viewChildren(PhxWidgetGridComponent, { read: CdkDropList });
  private readonly custom = signal((this.boot.payload()?.dashboard_aside ?? null) !== null);

  readonly visible = computed(() => this.widgets().filter((widget) => widget.hidden !== true));
  readonly hidden = computed(() => this.widgets().filter((widget) => widget.hidden === true));
  protected readonly stats = computed(() =>
    this.visible().filter((widget) => widget.kind === 'stat'),
  );
  protected readonly cards = computed(() =>
    this.visible().filter((widget) => widget.kind !== 'stat' && !this.vacant(widget)),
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
    this.widgets().map((widget) => ({
      id: widget.func,
      label: this.titleOf(this.stateOf(widget)),
      shown: widget.hidden !== true,
    })),
  );

  protected readonly title = computed(() => this.i18n.t(HOME_TITLE_KEY));
  protected readonly emptyLabel = computed(() => this.i18n.t(HOME_EMPTY_KEY));
  protected readonly tilesEmptyLabel = computed(() => this.i18n.t(HOME_TILES_EMPTY_KEY));
  protected readonly dragLabel = computed(() => this.i18n.t(HOME_DRAG_KEY));
  protected readonly sparklineLabel = computed(() => this.i18n.t(HOME_SPARKLINE_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly locale = computed(() => this.i18n.lang() ?? undefined);

  constructor() {
    for (const widget of this.widgets()) {
      void this.reload(widget);
    }
    void this.loadBadges();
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

  protected orderOf(column: CardColumn): string[] {
    return column.cards.map((widget) => widget.func);
  }

  protected stateOf(widget: BootWidget): WidgetState {
    return this.states().get(widget.func) ?? { phase: 'loading', widget };
  }

  protected titleOf(state: WidgetState): string {
    const own = state.widget.title ?? null;
    if (own !== null) {
      return this.i18n.t(own);
    }
    return state.phase === 'ready'
      ? this.i18n.t(state.descriptor.ui?.title ?? state.descriptor.name)
      : state.widget.func;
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

  protected failureOf(widget: BootWidget, state: WidgetState): string | null {
    const error =
      state.phase === 'failed' ? state.error : (this.failures().get(widget.func) ?? null);
    return error === null ? null : describeError(this.i18n, error);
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

  protected openLabel(state: WidgetState): string {
    const title = state.phase === 'ready' ? this.i18n.t(state.target) : state.widget.func;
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

  protected retry(widget: BootWidget): void {
    const list = this.lists().find((item) => item.widget().func === widget.func);
    if (list !== undefined) {
      list.refresh();
      return;
    }
    void this.reload(widget);
  }

  protected async reload(widget: BootWidget): Promise<void> {
    const current = this.widgets().find((item) => item.func === widget.func) ?? widget;
    this.failures.update((failures) => without(failures, current.func));
    const state = await this.dashboard.load(current, {
      range: this.ranges().get(current.func) ?? DEFAULT_RANGE,
      data: current.hidden !== true,
    });
    this.states.update((states) => new Map(states).set(state.widget.func, state));
  }

  protected listFailed(widget: BootWidget, error: CallError | null): void {
    this.failures.update((failures) =>
      error === null ? without(failures, widget.func) : new Map(failures).set(widget.func, error),
    );
  }

  protected async pickRange(widget: BootWidget, range: ChartRange): Promise<void> {
    this.ranges.update((ranges) => new Map(ranges).set(widget.func, range));
    this.busy.update((busy) => new Set(busy).add(widget.func));
    try {
      await this.reload(widget);
    } finally {
      this.busy.update((busy) => {
        const next = new Set(busy);
        next.delete(widget.func);
        return next;
      });
    }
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
        this.change({ widgets: reordered(this.widgets(), order) });
      }
      return;
    }
    const moved = this.orderOf(source);
    const received = this.orderOf(target);
    transferArrayItem(moved, received, from, to);
    const main = target.id === MAIN ? received : moved;
    const aside = target.id === ASIDE ? received : moved;
    this.change({ widgets: placed(this.widgets(), main, aside), aside: true });
  }

  protected collapse(widget: BootWidget, collapsed: boolean): void {
    if ((widget.collapsed === true) !== collapsed) {
      this.change({ widgets: withCollapsed(this.widgets(), widget.func, collapsed) });
    }
  }

  protected chooseRefresh(seconds: number): void {
    this.change({ refresh: seconds });
  }

  protected toggleTile(screen: string): void {
    const tile = this.tiles().find((item) => item.screen === screen);
    if (tile !== undefined) {
      this.change({ tiles: withTileHidden(this.tiles(), screen, tile.hidden !== true) });
    }
  }

  protected toggleCard(func: string): void {
    const widget = this.widgets().find((item) => item.func === func);
    if (widget === undefined) {
      return;
    }
    const hide = widget.hidden !== true;
    this.change({ widgets: withHidden(this.widgets(), func, hide) });
    if (!hide) {
      void this.reload(widget);
    }
  }

  protected restoreCards(): void {
    const revealed = this.hidden();
    this.change({ widgets: withEveryWidgetShown(this.widgets()) });
    for (const widget of revealed) {
      void this.reload(widget);
    }
  }

  private change(patch: {
    widgets?: readonly BootWidget[];
    tiles?: readonly BootShortcut[];
    refresh?: number;
    aside?: boolean;
  }): void {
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
    void this.dashboard.save({
      widgets: this.widgets(),
      tiles: this.tiles(),
      refresh: this.refresh(),
      aside: this.custom(),
    });
  }

  private async loadBadges(): Promise<void> {
    const named = this.tiles().filter((tile) => (tile.badge ?? null) !== null);
    const texts = await Promise.all(
      named.map(
        async (tile) => [tile.screen, await this.dashboard.badgeOf(tile.badge ?? '')] as const,
      ),
    );
    this.badges.set(
      new Map(texts.flatMap(([screen, text]) => (text === null ? [] : [[screen, text] as const]))),
    );
  }

  private async refreshAll(): Promise<void> {
    const reloads = this.visible()
      .filter((widget) => widget.kind !== 'list')
      .map((widget) => this.reload(widget));
    for (const list of this.lists()) {
      list.refresh();
    }
    await Promise.all([...reloads, this.loadBadges()]);
  }
}

function columnIdOf(list: Pick<CdkDropList, 'element'>): string | null {
  return list.element.nativeElement.getAttribute('data-column');
}

function without<V>(map: ReadonlyMap<string, V>, key: string): ReadonlyMap<string, V> {
  if (!map.has(key)) {
    return map;
  }
  const next = new Map(map);
  next.delete(key);
  return next;
}
