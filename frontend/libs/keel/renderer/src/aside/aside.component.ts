import { Location, NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  Injector,
  computed,
  contentChild,
  effect,
  forwardRef,
  inject,
  input,
  signal,
  untracked,
  viewChild,
  type TemplateRef,
  type WritableSignal,
} from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import {
  ActivatedRoute,
  NavigationCancel,
  NavigationCancellationCode,
  NavigationEnd,
  NavigationError,
  NavigationSkipped,
  Router,
  type Event as RouterEvent,
  type UrlTree,
} from '@angular/router';
import { KeelBoot, KeelCallError, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';
import type { Descriptor } from '@globalart/keel/meta';
import {
  PhxConfirmService,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxLoaderComponent,
  PhxResizeEdgeComponent,
} from '@globalart/phoenix-ui';
import {
  distinctUntilChanged,
  filter,
  firstValueFrom,
  from,
  map,
  of,
  pairwise,
  startWith,
  switchMap,
  timer,
  type Observable,
} from 'rxjs';
import { keyOf } from '../action/runner';
import { KeelListComponent } from '../list/list.component';
import type { KeelCanPick } from '../master-detail/master-detail.component';
import { AT_PARAM, SELECTED_PARAM, rowTarget, selectionOf } from '../master-detail/selection';
import { KeelNavigation, type ScreenTarget } from '../navigation';
import { injectKeelViews, viewOf } from '../views';
import { KEEL_WORKSPACE } from '../workspace';
import { AT_LIMIT, encodeAt, hasRowField, holdsRowParams, parseAt } from './address';
import { KeelAside, type KeelAsideRows } from './aside';
import { KEEL_ASIDE_CONTENT, type KeelAsideContent } from './content';
import { followFocus, isEscapeForPanel } from './focus';
import { menuIconOf } from './menu-icon';
import { KeelAsideShownDirective } from './shown.directive';
import { ASIDE_STATE, entryOf, pageOf, reachOf, type AsideEntry } from './trail';
import { KeelAsideWidth, WIDTH_STEP } from './width';

const PAUSE_MS = 250;
const DENIED: readonly string[] = ['not_found', 'forbidden'];

interface Shown {
  kind: 'show';
  row: string;
  target: ScreenTarget;
  key: string;
  unaddressed: boolean;
}

type Wanted = Shown | { kind: 'none' } | { kind: 'drop' };

type Loaded = Shown[] | { refused: string } | null;

interface Told {
  name: string;
  kind: string;
}

interface Content {
  key: string;
  target: ScreenTarget;
  injector: Injector;
  title: WritableSignal<string | null>;
  told: WritableSignal<Told | null>;
}

interface Going {
  replace: boolean;
  keepFragment: boolean;
  state?: Record<string, unknown>;
}

const NOTHING: Wanted = { kind: 'none' };
const BROKEN: Wanted = { kind: 'drop' };
const NO_STEPS: ReadonlySet<number> = new Set();

function show(row: string, target: ScreenTarget, unaddressed: boolean): Shown {
  return { kind: 'show', row, target, key: `${row}\n${encodeAt(target)}`, unaddressed };
}

function isStay(event: RouterEvent): boolean {
  return (
    event instanceof NavigationCancel && event.code === NavigationCancellationCode.GuardRejected
  );
}

function isSettled(event: RouterEvent): boolean {
  if (event instanceof NavigationCancel) {
    return (
      event.code !== NavigationCancellationCode.SupersededByNewNavigation &&
      event.code !== NavigationCancellationCode.Redirect
    );
  }
  return (
    event instanceof NavigationEnd ||
    event instanceof NavigationError ||
    event instanceof NavigationSkipped
  );
}

@Component({
  selector: 'keel-aside',
  imports: [
    KeelAsideShownDirective,
    NgTemplateOutlet,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxResizeEdgeComponent,
  ],
  template: `
    <div class="under" [attr.inert]="frame() ? '' : null"><ng-content /></div>
    <div #layer *keelAsideShown="frame()" class="layer" [class.wide]="full()">
      <button
        type="button"
        class="veil"
        tabindex="-1"
        aria-hidden="true"
        (mousedown)="$event.preventDefault()"
        (click)="close()"
      ></button>
      <section
        #panel
        class="panel"
        tabindex="-1"
        role="dialog"
        aria-modal="true"
        [attr.aria-label]="region()"
        [style.width.px]="full() ? null : width.size()"
      >
        @if (!full() && width.size(); as size) {
          <phx-resize-edge
            [label]="labels().resize"
            [size]="size"
            [min]="width.limits().min"
            [max]="width.limits().max"
            [step]="step"
            (resized)="width.resize($event)"
            (settled)="width.keep()"
            (restored)="width.reset()"
          />
        }
        <header class="head">
          @if (full()) {
            <button type="button" class="to-list" (click)="close()">
              <phx-icon name="arrow-left" [size]="16" />
              <span>{{ listName() }}</span>
            </button>
          }
          @if (crumbs().length > 0) {
            <button
              phxIconButton
              type="button"
              class="back"
              icon="arrow-left"
              [label]="labels().back"
              [title]="labels().back"
              (click)="retrace(1)"
            ></button>
            <nav class="crumbs">
              @for (crumb of crumbs(); track $index) {
                @if (crumb === null) {
                  <span>…</span>
                } @else {
                  <button type="button" class="crumb" (click)="retrace(crumb.count)">
                    {{ crumb.name }}
                  </button>
                }
                <span aria-hidden="true">›</span>
              }
              <span class="current">{{ name() }}</span>
            </nav>
          } @else {
            @if (kind(); as shownKind) {
              <span class="kind">
                @if (icon(); as shownIcon) {
                  <phx-icon [name]="shownIcon" [size]="16" />
                }
                <span>{{ shownKind }}</span>
              </span>
            }
          }
          <span class="spacer"></span>
          <button
            phxIconButton
            type="button"
            class="previous"
            icon="chevron-up"
            [label]="labels().previous"
            [title]="labels().previous"
            [disabled]="!waiting() && !arrows().previous"
            [attr.aria-disabled]="waiting() || null"
            (click)="move(-1)"
          ></button>
          <button
            phxIconButton
            type="button"
            class="next"
            icon="chevron-down"
            [label]="labels().next"
            [title]="labels().next"
            [disabled]="!waiting() && !arrows().next"
            [attr.aria-disabled]="waiting() || null"
            (click)="move(1)"
          ></button>
          @if (!width.narrow()) {
            <button
              phxIconButton
              type="button"
              class="width"
              [icon]="wide() ? 'minimize-2' : 'maximize-2'"
              [label]="wide() ? labels().narrow : labels().widen"
              [title]="wide() ? labels().narrow : labels().widen"
              (click)="toggleWide()"
            ></button>
          }
          <button
            phxIconButton
            type="button"
            class="open-tab"
            icon="external-link"
            [label]="labels().openTab"
            [title]="labels().openTab"
            (click)="openInTab()"
          ></button>
          <button
            phxIconButton
            type="button"
            class="close"
            icon="x"
            [label]="labels().close"
            [title]="labels().close"
            (click)="close()"
          ></button>
        </header>
        <div class="body" tabindex="0">
          @for (item of contents(); track item.key) {
            <ng-container
              *ngTemplateOutlet="
                screen();
                context: { $implicit: item.target };
                injector: item.injector
              "
            />
          } @empty {
            <phx-loader [size]="24" />
          }
        </div>
      </section>
    </div>
    <p class="said" role="status">{{ said() }}</p>
  `,
  styles: `
    :host,
    .under {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    .said {
      position: absolute;
      width: 1px;
      height: 1px;
      margin: 0;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
    .layer {
      position: fixed;
      inset: 0;
      display: flex;
      justify-content: flex-end;
      z-index: var(--phx-z-drawer);
    }
    .veil {
      position: absolute;
      inset: 0;
      background: color-mix(
        in srgb,
        color-mix(in srgb, var(--phx-c-secondary-10) 60%, black) 55%,
        transparent
      );
      border: 0;
      padding: 0;
      cursor: default;
      animation: veil-appears var(--phx-transition-fast);
    }
    .panel {
      position: relative;
      display: flex;
      flex-direction: column;
      box-sizing: border-box;
      min-height: 0;
      width: min(100%, clamp(560px, 53%, 880px));
      background: var(--phx-surface);
      border: 0;
      border-inline-start: 1px solid var(--phx-line-strong);
      box-shadow: var(--phx-shadow);
      animation: panel-appears var(--phx-transition);
    }
    .panel:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    .wide .panel {
      width: calc(100% - var(--keel-aside-left, 0px));
      overflow: hidden;
    }
    .head {
      display: flex;
      align-items: center;
      gap: 0.25rem;
      padding: 0.5rem 1rem;
    }
    .to-list {
      display: flex;
      align-items: center;
      gap: 0.25rem;
      min-width: 0;
      margin-inline-end: 0.5rem;
      white-space: nowrap;
      border: 0;
      background: none;
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      cursor: pointer;
    }
    .kind {
      display: flex;
      align-items: center;
      gap: 0.5rem;
      min-width: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .kind span {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .to-list + .kind {
      border-inline-start: 1px solid var(--phx-line-strong);
      padding-inline-start: 0.75rem;
    }
    .crumbs {
      display: flex;
      align-items: center;
      gap: 0.25rem;
      min-width: 0;
      white-space: nowrap;
    }
    .crumb {
      border: 0;
      background: none;
      padding: 0;
      font: inherit;
      color: inherit;
      cursor: pointer;
    }
    .current {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .spacer {
      flex: 1;
    }
    .previous[aria-disabled='true'],
    .next[aria-disabled='true'] {
      color: var(--phx-ink-disabled);
      cursor: not-allowed;
    }
    .body {
      flex: 1;
      min-height: 0;
      overflow: auto;
      padding: 0 1rem 1rem;
    }
    .body:focus-visible {
      outline: var(--phx-focus-ring);
      outline-offset: -2px;
    }
    @keyframes panel-appears {
      from {
        opacity: 0;
        transform: translateX(2rem);
      }
    }
    @keyframes veil-appears {
      from {
        opacity: 0;
      }
    }
    .leaving {
      pointer-events: none;
    }
    .leaving .veil {
      animation: veil-leaves var(--phx-transition) forwards;
    }
    .leaving .panel {
      animation: panel-leaves var(--phx-transition) forwards;
    }
    @keyframes veil-leaves {
      to {
        opacity: 0;
      }
    }
    @keyframes panel-leaves {
      to {
        opacity: 0;
        transform: translateX(2rem);
      }
    }
    @media (prefers-reduced-motion: reduce) {
      .veil,
      .panel,
      .leaving .veil,
      .leaving .panel {
        animation: none;
      }
    }
  `,
  providers: [
    { provide: KeelAside, useExisting: forwardRef(() => KeelAsideComponent) },
    KeelAsideWidth,
  ],
  host: { '(document:keydown.escape)': 'onEscape($event)' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAsideComponent implements KeelAside {
  readonly descriptor = input.required<Descriptor>();
  readonly params = input.required<Record<string, unknown>>();
  readonly selected = input.required<string | null>();
  readonly at = input<unknown>();
  readonly screen = input.required<TemplateRef<{ $implicit: ScreenTarget }>>();
  readonly consent = input<KeelCanPick>(() => true);

  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly location = inject(Location);
  private readonly outer = inject(KeelNavigation);
  private readonly boot = inject(KeelBoot);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly views = injectKeelViews();
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly confirms = inject(PhxConfirmService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly layer = viewChild<ElementRef<HTMLElement>>('layer');
  private readonly panel = viewChild<ElementRef<HTMLElement>>('panel');
  private readonly shown = viewChild(KeelAsideShownDirective);
  protected readonly width = inject(KeelAsideWidth);
  protected readonly step = WIDTH_STEP;
  private readonly list = contentChild(KeelListComponent);

  private readonly rows = signal<KeelAsideRows | null>(null);
  private readonly entry = signal<AsideEntry | null>(null);
  private readonly pending = signal<object | null>(null);
  private readonly dry = signal(NO_STEPS);
  protected readonly wide = signal(false);
  private page: number | null = null;
  private turn = 0;
  private travelling = false;
  private lost = false;

  readonly row = computed(() => this.selected());

  private readonly wanted = computed<Wanted>(() => {
    const row = this.selected();
    const given = this.at();
    const addressed = given !== undefined && given !== null;
    if (row === null) {
      return addressed ? BROKEN : NOTHING;
    }
    const descriptor = this.descriptor();
    const detail = descriptor.ui?.detail ?? null;
    if (detail === null) {
      return NOTHING;
    }
    if (addressed) {
      const target = parseAt(given);
      return target !== null && holdsRowParams(detail, target) ? show(row, target, false) : BROKEN;
    }
    if (hasRowField(detail, keyOf(descriptor))) {
      const rows = this.rows();
      const target = rows?.target(row) ?? null;
      if (target !== null) {
        return show(row, target, true);
      }
      return rows !== null && this.listed() ? BROKEN : NOTHING;
    }
    const target = rowTarget(descriptor, detail, row, this.params());
    return target === null ? BROKEN : show(row, target, false);
  });

  private readonly loaded = toSignal(
    toObservable(this.wanted).pipe(
      map((wanted) => (wanted.kind === 'show' ? wanted : null)),
      distinctUntilChanged((a, b) => a?.key === b?.key),
      startWith(null),
      pairwise(),
      switchMap(([previous, next]) => this.load(previous, next)),
    ),
    { initialValue: null },
  );

  protected readonly frame = computed(
    () => this.wanted().kind === 'show' && Array.isArray(this.loaded()),
  );
  protected readonly contents = computed(() => {
    const loaded = this.loaded();
    return Array.isArray(loaded) ? loaded.map((item) => this.content(item)) : [];
  });
  private readonly title = computed(() => this.contents()[0]?.title() ?? null);
  private readonly told = computed(() => this.contents()[0]?.told() ?? null);
  protected readonly name = computed(
    () => this.told()?.name || this.entry()?.label || this.title() || '',
  );
  protected readonly full = computed(() => this.wide() || this.width.narrow());
  protected readonly kind = computed(() => this.told()?.kind || this.title());
  protected readonly icon = computed(() => menuIconOf(this.boot.menu(), this.descriptor().name));
  protected readonly listName = computed(() =>
    this.i18n.t(this.descriptor().ui?.title ?? this.descriptor().name),
  );
  protected readonly crumbs = computed(() => {
    const back = this.entry()?.back ?? [];
    const steps = back.map((step, index) => ({ name: step.name, count: back.length - index }));
    return steps.length > 2 ? [steps[0], null, steps[steps.length - 1]] : steps;
  });
  protected readonly waiting = computed(() => this.pending() !== null);
  protected readonly arrows = computed(() => ({
    previous: this.canMove(-1),
    next: this.canMove(1),
  }));
  protected readonly region = computed(() => {
    const known = [this.told()?.name || this.entry()?.label, this.kind()].filter(
      (part): part is string => !!part,
    );
    return known.length === 0 ? this.i18n.t('keel.aside.region') : [...new Set(known)].join(', ');
  });
  protected readonly said = computed(() =>
    this.kind() === null ? '' : this.i18n.t('keel.aside.opened', { name: this.region() }),
  );
  protected readonly labels = computed(() => ({
    back: this.i18n.t('keel.aside.back'),
    previous: this.i18n.t('keel.aside.previous'),
    next: this.i18n.t('keel.aside.next'),
    widen: this.i18n.t('keel.aside.widen'),
    narrow: this.i18n.t('keel.aside.narrow'),
    openTab: this.i18n.t('keel.aside.open_tab'),
    close: this.i18n.t('keel.aside.close'),
    resize: this.i18n.t('keel.aside.resize'),
  }));

  constructor() {
    this.wide.set(entryOf(this.location.getState())?.wide ?? false);
    this.settle();
    this.router.events
      .pipe(
        filter((event) => event instanceof NavigationEnd || event instanceof NavigationSkipped),
        takeUntilDestroyed(),
      )
      .subscribe(() => {
        if (this.connected()) {
          this.settle();
        }
      });
    effect(() => {
      const wanted = this.wanted();
      const loaded = this.loaded();
      untracked(() => {
        const refused = loaded !== null && !Array.isArray(loaded) ? loaded.refused : null;
        if (wanted.kind === 'drop' || (wanted.kind === 'show' && wanted.key === refused)) {
          this.discard();
        } else if (wanted.kind === 'show' && wanted.unaddressed) {
          this.address(wanted);
        }
      });
    });
    this.width.follow(this.host.nativeElement, this.layer);
    const redrawn = computed(() => [this.contents(), this.full(), this.width.narrow()]);
    const standing = computed(() => (this.frame() ? this.panel() : undefined));
    followFocus(standing, redrawn, this.selected, (row) => this.rows()?.focus(row));
  }

  attach(rows: KeelAsideRows): () => void {
    this.rows.set(rows);
    return () => {
      if (this.rows() === rows) {
        this.rows.set(null);
      }
    };
  }

  async open(row: string, target: ScreenTarget, label?: string): Promise<boolean> {
    if (row === '' || !holdsRowParams(this.descriptor().ui?.detail ?? null, target)) {
      return true;
    }
    const turn = this.interrupt();
    const fits = await this.stands(target);
    if (turn !== this.turn || !this.connected()) {
      return true;
    }
    if (!fits) {
      return this.unlessStayed(() =>
        label === undefined ? this.outer.screen(target) : this.outer.object(target, label),
      );
    }
    const at = this.atOf(row, target);
    const entry = this.entry();
    if (entry === null) {
      const base = this.baseOf(this.router.parseUrl(this.router.url));
      return this.go(
        { row, at, base, label: null, back: [], owned: 1, linked: false },
        { replace: false, keepFragment: false, state: target.state },
      );
    }
    if (entry.row === row && entry.at === at && entry.back.length === 0) {
      return true;
    }
    return this.go(
      { ...entry, row, at, label: null, back: [] },
      { replace: true, keepFragment: true, state: target.state },
    );
  }

  widen(): void {
    this.setWide(true);
  }

  holds(): boolean {
    return this.frame();
  }

  leaving(): boolean {
    return this.shown()?.leaving() === true;
  }

  spent(): boolean {
    return this.lost;
  }

  protected toggleWide(): void {
    this.setWide(!this.wide());
  }

  protected async close(): Promise<boolean> {
    const entry = this.entry();
    if (entry === null) {
      return true;
    }
    this.interrupt();
    if (entry.owned > 0) {
      const gone = await this.travel(-entry.owned);
      if (!gone || !entry.linked) {
        return gone;
      }
      this.workspace?.agree?.();
    }
    return this.go(null, { replace: true, keepFragment: false });
  }

  protected retrace(count: number): Promise<boolean> {
    const entry = this.entry();
    if (entry === null || count < 1 || count > entry.back.length) {
      return Promise.resolve(true);
    }
    if (count <= reachOf(entry)) {
      return this.travel(-count);
    }
    const { at, label } = entry.back[entry.back.length - count];
    return this.go(
      { ...entry, at, label, back: entry.back.slice(0, -count), owned: 0, linked: true },
      { replace: true, keepFragment: false },
    );
  }

  protected async move(step: 1 | -1): Promise<void> {
    const rows = this.rows();
    const entry = this.entry();
    if (rows === null || entry === null || !this.canMove(step)) {
      return;
    }
    const token = {};
    this.pending.set(token);
    const held = (): boolean => this.pending() === token;
    let reached = entry.row;
    let hops = 0;
    let found: { row: string; target: ScreenTarget } | null = null;
    while (found === null && held()) {
      const next = await rows.beside(reached, step);
      if (next === null || next === reached) {
        break;
      }
      reached = next;
      hops += 1;
      const target = rows.target(next);
      if (target !== null && (await this.stands(target))) {
        found = { row: next, target };
      }
    }
    const onScreen = (): boolean => held() && this.connected();
    if (found !== null && onScreen() && (await this.consent()()) && onScreen()) {
      this.workspace?.agree?.();
      await this.open(found.row, found.target);
      return;
    }
    if (found === null && held()) {
      this.dry.update((dry) => new Set(dry).add(step));
    }
    if (this.rows() === rows && (this.entry()?.row ?? entry.row) === entry.row) {
      await this.walkBack(rows, entry.row, reached, hops, step);
    }
    if (held()) {
      this.pending.set(null);
    }
  }

  private async walkBack(
    rows: KeelAsideRows,
    origin: string,
    reached: string,
    hops: number,
    step: 1 | -1,
  ): Promise<void> {
    let from = reached;
    for (let left = hops; left > 0 && !rows.has(origin, step); left -= 1) {
      const next = await rows.beside(from, step === 1 ? -1 : 1);
      if (next === null || next === from) {
        return;
      }
      from = next;
    }
  }

  protected async openInTab(): Promise<void> {
    const wanted = this.wanted();
    if (wanted.kind !== 'show' || !(await this.consent()())) {
      return;
    }
    this.workspace?.agree?.();
    const fragment = this.router.parseUrl(this.router.url).fragment;
    const target = fragment === null ? wanted.target : { ...wanted.target, fragment };
    const label = this.entry()?.label ?? null;
    await (label === null ? this.outer.screen(target) : this.outer.object(target, label));
  }

  protected onEscape(event: Event): void {
    if (
      !this.frame() ||
      !this.connected() ||
      this.confirms.confirms().length > 0 ||
      !isEscapeForPanel(event, this.host.nativeElement)
    ) {
      return;
    }
    event.preventDefault();
    void this.close();
  }

  private listed(): boolean {
    return (this.list()?.fetch().total() ?? null) !== null;
  }

  private canMove(step: 1 | -1): boolean {
    const rows = this.rows();
    const entry = this.entry();
    return (
      rows !== null &&
      entry !== null &&
      entry.back.length === 0 &&
      this.pending() === null &&
      !this.dry().has(step) &&
      rows.has(entry.row, step)
    );
  }

  private load(previous: Shown | null, next: Shown | null): Observable<Loaded> {
    if (next === null) {
      return of(null);
    }
    const paged = previous !== null && previous.row !== next.row;
    const content = from(this.stands(next.target)).pipe(
      switchMap((fits): Observable<Loaded> => {
        if (!fits) {
          return of({ refused: next.key });
        }
        return paged ? timer(PAUSE_MS).pipe(map(() => [next])) : of([next]);
      }),
    );
    return paged ? content.pipe(startWith<Loaded>([])) : content;
  }

  private stands(target: ScreenTarget): Promise<boolean> {
    const view = viewOf(this.views, target.screen);
    const listed = this.boot.views().includes(target.screen);
    const refused = view === undefined ? listed : view.aside !== true;
    if (refused || encodeAt(target).length > AT_LIMIT) {
      return Promise.resolve(false);
    }
    if (listed) {
      return Promise.resolve(true);
    }
    return this.descriptors.get(target.screen).then(
      (descriptor) => view !== undefined || descriptor.kind === 'get' || descriptor.kind === 'form',
      (error: unknown) => !(error instanceof KeelCallError && DENIED.includes(error.error.code)),
    );
  }

  private content(item: Shown): Content {
    const title = signal<string | null>(null);
    const told = signal<Told | null>(null);
    const alive = (): boolean =>
      untracked(() => {
        const wanted = this.wanted();
        return (
          wanted.kind === 'show' && wanted.key === item.key && this.contents().includes(content)
        );
      });
    const injector = Injector.create({
      parent: this.injector,
      providers: [
        { provide: KeelNavigation, useValue: this.stepping(alive) },
        { provide: KeelAside, useValue: this.within(alive, told) },
        {
          provide: KEEL_ASIDE_CONTENT,
          useValue: { named: (text: string) => title.set(text) } satisfies KeelAsideContent,
        },
      ],
    });
    const content: Content = { key: item.key, target: item.target, injector, title, told };
    return content;
  }

  private stepping(alive: () => boolean): KeelNavigation {
    return Object.assign(Object.create(this.outer) as KeelNavigation, {
      screen: (target: ScreenTarget) =>
        alive() ? this.follow(target, null) : Promise.resolve(false),
      object: (target: ScreenTarget, label: string) =>
        alive() ? this.follow(target, label) : Promise.resolve(false),
      replace: (target: ScreenTarget) => (alive() ? this.swap(target) : Promise.resolve(false)),
      leave: () => {
        if (alive()) {
          this.leave();
        }
      },
    });
  }

  private within(alive: () => boolean, told: WritableSignal<Told | null>): KeelAside {
    return {
      row: signal(null).asReadonly(),
      open: (row, target, label) =>
        row === '' || !alive()
          ? Promise.resolve(true)
          : this.unlessStayed(() => this.follow(target, null, label ?? null)),
      attach: () => () => undefined,
      widen: () => {
        if (alive()) {
          this.widen();
        }
      },
      about: (name, kind) => told.set({ name, kind }),
    };
  }

  private async follow(
    target: ScreenTarget,
    label: string | null,
    tab: string | null = label,
  ): Promise<boolean> {
    if (!this.reachable()) {
      return false;
    }
    const turn = this.turn;
    const fits = await this.stands(target);
    const entry = this.entry();
    if (turn !== this.turn || entry === null || !this.reachable()) {
      return false;
    }
    if (!fits) {
      return tab === null ? this.outer.screen(target) : this.outer.object(target, tab);
    }
    const at = this.atOf(entry.row, target);
    if (at === entry.at) {
      return true;
    }
    if (target.agreed === true) {
      this.workspace?.agree?.();
    }
    if (entry.back.at(-1)?.at === at) {
      return this.retrace(1);
    }
    const left = { at: entry.at, label: entry.label, name: this.name() };
    return this.go(
      { ...entry, at, label, back: [...entry.back, left], owned: entry.owned + 1 },
      { replace: false, keepFragment: false, state: target.state },
    );
  }

  private async swap(target: ScreenTarget): Promise<boolean> {
    if (!this.reachable()) {
      return false;
    }
    const turn = this.turn;
    const fits = await this.stands(target);
    const entry = this.entry();
    if (turn !== this.turn || entry === null || !this.reachable()) {
      return false;
    }
    if (fits) {
      const at = this.atOf(entry.row, target);
      if (at !== entry.at && target.agreed === true) {
        this.workspace?.agree?.();
      }
      return this.go({ ...entry, at }, { replace: true, keepFragment: true, state: target.state });
    }
    if (target.agreed !== true && !(await this.consent()())) {
      return false;
    }
    this.workspace?.agree?.();
    return (await this.close()) && this.outer.screen(target);
  }

  private leave(): void {
    const entry = this.entry();
    if (!this.reachable() || entry === null) {
      return;
    }
    this.workspace?.agree?.();
    void (entry.back.length > 0 ? this.retrace(1) : this.close());
  }

  private atOf(row: string, target: ScreenTarget): string | null {
    const at = encodeAt(target);
    return at === this.usual(row) ? null : at;
  }

  private usual(row: string): string | null {
    const descriptor = this.descriptor();
    const detail = descriptor.ui?.detail ?? null;
    if (detail === null || hasRowField(detail, keyOf(descriptor))) {
      return null;
    }
    const target = rowTarget(descriptor, detail, row, this.params());
    return target === null ? null : encodeAt(target);
  }

  private address(wanted: Shown): void {
    const entry = this.entry();
    if (entry !== null && entry.row === wanted.row && this.connected()) {
      void this.go(
        { ...entry, at: encodeAt(wanted.target) },
        { replace: true, keepFragment: true },
      );
    }
  }

  private discard(): void {
    if (this.connected()) {
      void this.go(null, { replace: true, keepFragment: false });
    }
  }

  private go(entry: AsideEntry | null, going: Going): Promise<boolean> {
    const kept = entry === null ? {} : { [ASIDE_STATE]: { ...entry, wide: this.wide() } };
    return this.unlessStayed(() =>
      this.router.navigate([], {
        relativeTo: this.route,
        queryParams: { [SELECTED_PARAM]: entry?.row ?? null, [AT_PARAM]: entry?.at ?? null },
        queryParamsHandling: 'merge',
        replaceUrl: going.replace,
        preserveFragment: going.keepFragment,
        state: { ...going.state, ...kept },
      }),
    );
  }

  private travel(delta: number): Promise<boolean> {
    if (this.travelling) {
      return Promise.resolve(false);
    }
    this.travelling = true;
    const settled = firstValueFrom(
      this.router.events.pipe(
        filter(isSettled),
        map((event) => !isStay(event)),
      ),
    ).finally(() => (this.travelling = false));
    this.location.historyGo(delta);
    return settled;
  }

  private async unlessStayed(run: () => Promise<unknown>): Promise<boolean> {
    let stayed = false;
    const watch = this.router.events.subscribe((event) => (stayed ||= isStay(event)));
    try {
      await run();
    } finally {
      watch.unsubscribe();
    }
    return !stayed;
  }

  private interrupt(): number {
    this.pending.set(null);
    return ++this.turn;
  }

  private settle(): void {
    const tree = this.router.parseUrl(this.router.url);
    const row = selectionOf(tree.queryParams);
    if (row === null) {
      this.take(null);
      return;
    }
    const given: unknown = tree.queryParams[AT_PARAM];
    const at = typeof given === 'string' ? given : null;
    const base = this.baseOf(tree);
    const state = this.location.getState();
    const page = pageOf(state);
    const held = entryOf(state);
    if (held !== null && held.row === row && held.at === at && held.base === base) {
      this.page = page;
      this.take(held);
      return;
    }
    const memory = this.entry();
    let next: AsideEntry;
    if (memory !== null && memory.row === row && memory.at === at) {
      next =
        this.page === page && memory.base === base
          ? memory
          : { ...memory, base, owned: 0, linked: true };
    } else {
      next = { row, at, base, label: null, back: [], owned: 0, linked: true };
    }
    this.page = page;
    this.take(next);
    this.stamp(next);
  }

  private take(next: AsideEntry | null): void {
    const previous = untracked(this.entry);
    if (previous?.row !== next?.row || previous?.back.length !== next?.back.length) {
      this.pending.set(null);
    }
    if (previous?.row !== next?.row) {
      this.dry.set(NO_STEPS);
    }
    if (next === null) {
      this.wide.set(false);
    }
    this.entry.set(next);
  }

  private baseOf(tree: UrlTree): string {
    const kept = Object.keys(tree.queryParams)
      .filter((name) => name !== SELECTED_PARAM && name !== AT_PARAM)
      .sort()
      .map((name) => [name, tree.queryParams[name] as unknown]);
    return JSON.stringify([this.router.url.split(/[?#]/)[0], kept]);
  }

  private stamp(entry: AsideEntry): void {
    const state = this.location.getState();
    this.location.replaceState(this.location.path(true), '', {
      ...(isObject(state) ? state : {}),
      [ASIDE_STATE]: { ...entry, wide: untracked(this.wide) },
    });
  }

  private setWide(wide: boolean): void {
    this.wide.set(wide);
    const entry = untracked(this.entry);
    if (entry !== null && this.connected()) {
      this.stamp(entry);
    }
  }

  private connected(): boolean {
    return this.host.nativeElement.isConnected;
  }

  private reachable(): boolean {
    if (this.connected()) {
      return true;
    }
    this.lost = true;
    return false;
  }
}
