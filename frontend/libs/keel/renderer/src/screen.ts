import { Location, NgComponentOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  Injector,
  booleanAttribute,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { toObservable, toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router, type ParamMap } from '@angular/router';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
  isTaskRef,
} from '@globalart/keel/client';
import {
  defsOf,
  isObject,
  noticeOf,
  onceOf,
  propertiesOf,
  resolveSchema,
  unreachable,
  type Saved,
} from '@globalart/keel/forms';
import type { CallError, Descriptor } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxEmptyComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPanelComponent,
  PhxTabsService,
  PhxToastService,
} from '@globalart/phoenix-ui';
import {
  catchError,
  combineLatest,
  distinctUntilChanged,
  from,
  map,
  merge,
  of,
  scan,
  skip,
  startWith,
  switchMap,
  type Observable,
} from 'rxjs';
import { KeelActionComponent, routeAction } from './action/action.component';
import { KeelFollowedActions, arrivalOf, type Arrival } from './action/arrival';
import { successText } from './action/facts';
import { labelKeyOf } from './action/runner';
import { KeelAsideComponent } from './aside/aside.component';
import { KeelAsideCover } from './aside/cover';
import { KEEL_ASIDE_CONTENT } from './aside/content';
import { KEEL_SCREEN_DEPTH } from './depth';
import { KEEL_WORKSPACE, TAB_PARAM } from './workspace';
import { KeelFormScreenComponent } from './form/form-screen.component';
import { KeelListComponent } from './list/list.component';
import { KeelMasterDetailComponent } from './master-detail/master-detail.component';
import {
  AT_PARAM,
  SELECTED_PARAM,
  sameParams,
  selectionOf,
  withoutSelection,
} from './master-detail/selection';
import { KeelObjectComponent } from './object/object.component';
import { KeelReportComponent } from './report/report.component';
import { KeelStreamComponent } from './stream/stream.component';
import {
  BACK_KEY,
  COMPONENT_OFF_ERROR_KEY,
  COMPONENT_OFF_OPEN_KEY,
  COMPONENT_OFF_TEXT_KEY,
  COMPONENT_OFF_TITLE_KEY,
  DONE_KEY,
  FORBIDDEN_TITLE_KEY,
  NOTHING_SELECTED_KEY,
  NOT_FOUND_KEY,
  SCREEN_UNSUPPORTED_KEY,
  VIEW_MISSING_KEY,
  describeError,
} from './messages';
import { KeelNavigation, screenNavigation } from './navigation';
import { holdingSelection, passedSelection } from './selected';
import { titleKeyOf } from './title';
import {
  injectKeelViews,
  isKeelUnsaved,
  productOf,
  viewInjector,
  viewOf,
  type KeelView,
  type KeelViewContext,
} from './views';
import { KeelTreeComponent } from './tree/tree.component';
import { KeelWizardComponent } from './wizard/wizard.component';

export type ScreenState =
  | { phase: 'loading' }
  | { phase: 'view'; view: KeelView; injector: Injector; descriptor: Descriptor | null }
  | { phase: 'screen'; descriptor: Descriptor; params: Record<string, unknown> }
  | { phase: 'unselected'; descriptor: Descriptor }
  | { phase: 'missing'; product: string }
  | { phase: 'off'; error: CallError; openable: boolean }
  | { phase: 'failed'; error: CallError };

const LOADING: ScreenState = { phase: 'loading' };
const COMPONENTS_SCREEN = 'keel.component.list';
const NO_PARAMS: Record<string, unknown> = {};

const TYPED_FROM_QUERY: readonly string[] = ['integer', 'number', 'boolean', 'array'];

function parsedJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

function accepts(type: string, value: unknown): boolean {
  switch (type) {
    case 'integer':
      return Number.isInteger(value);
    case 'number':
      return typeof value === 'number' && Number.isFinite(value);
    case 'boolean':
      return typeof value === 'boolean';
    case 'array':
      return Array.isArray(value);
    default:
      return false;
  }
}

export function typedParams(
  params: Record<string, unknown>,
  schema: unknown,
): Record<string, unknown> {
  const properties = propertiesOf(schema);
  const defs = defsOf(schema);
  const typed: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(params)) {
    const { type } = resolveSchema(properties[key], defs);
    if (typeof value !== 'string' || type === null || !TYPED_FROM_QUERY.includes(type)) {
      typed[key] = value;
      continue;
    }
    const parsed = parsedJson(value);
    typed[key] = accepts(type, parsed) ? parsed : value;
  }
  return typed;
}

export function paramsOf(query: ParamMap, schema?: unknown): Record<string, unknown> {
  const params: Record<string, unknown> = {};
  for (const key of query.keys) {
    if (key === TAB_PARAM) {
      continue;
    }
    const values = query.getAll(key);
    params[key] = values.length === 1 ? values[0] : values;
  }
  return schema === undefined ? params : typedParams(params, schema);
}

function nestedDepth(): number {
  return (inject(KEEL_SCREEN_DEPTH, { optional: true, skipSelf: true }) ?? -1) + 1;
}

@Component({
  selector: 'keel-screen',
  imports: [
    NgComponentOutlet,
    PhxPanelComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxLoaderComponent,
    PhxEmptyComponent,
    PhxErrorComponent,
    PhxNotFoundComponent,
    KeelFormScreenComponent,
    KeelListComponent,
    KeelTreeComponent,
    KeelMasterDetailComponent,
    KeelObjectComponent,
    KeelReportComponent,
    KeelStreamComponent,
    KeelActionComponent,
    KeelWizardComponent,
    KeelAsideComponent,
  ],
  template: `
    @switch (state().phase) {
      @case ('loading') {
        <phx-panel
          ><div class="loading"><phx-loader [size]="24" /></div
        ></phx-panel>
      }
      @case ('view') {
        <ng-container *ngComponentOutlet="view().view.component; injector: view().injector" />
      }
      @case ('missing') {
        <phx-not-found [title]="notFoundTitle()" [text]="missingText()" [actionLabel]="null" />
      }
      @case ('off') {
        <phx-empty illustration="empty" [title]="off().title" [text]="off().text">
          @if (off().action; as action) {
            <button phxButton="primary" type="button" class="components" (click)="openComponents()">
              {{ action }}
            </button>
          }
        </phx-empty>
      }
      @case ('failed') {
        @if (failure().code === 'not_found') {
          <phx-not-found [title]="notFoundTitle()" [text]="message()" [actionLabel]="null" />
        } @else {
          <phx-panel><phx-error [title]="failedHeading()" [text]="described()" /></phx-panel>
        }
      }
      @case ('unselected') {
        <phx-panel>
          <phx-banner class="unselected" status="info">{{ unselectedText() }}</phx-banner>
          @if (closable()) {
            <button phxButton type="button" class="back" (click)="dismiss()">
              {{ backLabel() }}
            </button>
          }
        </phx-panel>
      }
      @case ('screen') {
        @switch (descriptor().kind) {
          @case ('list') {
            @switch (layout()) {
              @case ('tree') {
                <keel-tree [descriptor]="descriptor()" [params]="typedParams()" />
              }
              @case ('master-detail') {
                <keel-master-detail
                  [descriptor]="descriptor()"
                  [params]="typedParams()"
                  [selected]="selected()"
                  [detail]="detailScreen"
                  [canPick]="confirmPick"
                  (selectedChange)="select($event)"
                />
              }
              @default {
                @if (placesAside()) {
                  <keel-aside
                    [descriptor]="descriptor()"
                    [params]="typedParams()"
                    [selected]="selected()"
                    [at]="at()"
                    [screen]="besideScreen"
                    [consent]="confirmPick"
                  >
                    <keel-list [descriptor]="descriptor()" [params]="typedParams()" />
                  </keel-aside>
                } @else {
                  <keel-list [descriptor]="descriptor()" [params]="typedParams()" />
                }
              }
            }
          }
          @case ('form') {
            <keel-form-screen
              [descriptor]="descriptor()"
              [params]="typedParams()"
              [closable]="closable()"
              [canClose]="confirmDismiss"
              (saved)="finish($event)"
              (closed)="dismiss()"
            />
          }
          @case ('upload') {
            <keel-form-screen
              [descriptor]="descriptor()"
              [params]="typedParams()"
              [closable]="closable()"
              [canClose]="confirmDismiss"
              (saved)="finish($event)"
              (closed)="dismiss()"
            />
          }
          @case ('get') {
            <keel-object
              [descriptor]="descriptor()"
              [params]="typedParams()"
              [leaves]="afterScreen() !== null"
              (gone)="vanished.set(true)"
            />
          }
          @case ('report') {
            @defer (on immediate) {
              <keel-report [descriptor]="descriptor()" [params]="typedParams()" />
            } @placeholder {
              <phx-panel [title]="heading()" />
            }
          }
          @case ('stream') {
            @defer (on immediate) {
              <keel-stream [descriptor]="descriptor()" [params]="typedParams()" />
            } @placeholder {
              <phx-panel [title]="heading()" />
            }
          }
          @case ('action') {
            <keel-action
              [descriptor]="descriptor()"
              [params]="typedParams()"
              [arrival]="arrival"
              (done)="succeed($event)"
              (started)="begun($event)"
              (skipped)="goAfter()"
              (closed)="closed.emit()"
            />
          }
          @case ('wizard') {
            <keel-wizard
              [descriptor]="descriptor()"
              [params]="typedParams()"
              [closable]="closable()"
              [canClose]="confirmDismiss"
              (done)="finish($event)"
              (closed)="dismiss()"
            />
          }
          @default {
            <phx-not-found
              [title]="notFoundTitle()"
              [text]="unsupportedText()"
              [actionLabel]="null"
            />
          }
        }
      }
    }
    <ng-template #detailScreen let-target>
      <keel-screen [func]="target.screen" [params]="target.params" />
    </ng-template>
    <ng-template #besideScreen let-target>
      <keel-screen [func]="target.screen" [params]="target.params" beside />
    </ng-template>
  `,
  styles: `
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    .unselected {
      display: block;
    }
    .back {
      margin-top: 16px;
    }
    phx-empty ::ng-deep .title {
      font: var(--phx-heading-18);
    }
    phx-empty ::ng-deep .text {
      max-width: 480px;
      color: var(--phx-ink);
    }
  `,
  providers: [{ provide: KEEL_SCREEN_DEPTH, useFactory: nestedDepth }],
  host: {
    '[attr.data-screen]': 'func()',
    '[attr.data-phase]': 'state().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelScreenComponent {
  readonly func = input.required<string>();
  readonly params = input<Record<string, unknown> | null>(null);
  readonly beside = input(false, { transform: booleanAttribute });

  readonly done = output<Saved>();
  readonly closed = output<void>();

  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly tabs = inject(PhxTabsService);
  private readonly injector = inject(Injector);
  private readonly views = injectKeelViews();
  private readonly viewNames = toObservable(this.boot.views);
  private readonly router = inject(Router);
  private readonly navigation = inject(KeelNavigation);
  private readonly toasts = inject(PhxToastService);
  private readonly followed = inject(KeelFollowedActions);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly location = inject(Location);
  private readonly depth = inject(KEEL_SCREEN_DEPTH);
  private readonly route = inject(ActivatedRoute, { optional: true });
  private readonly query = this.route
    ? toSignal(this.route.queryParamMap.pipe(map(paramsOf)), { initialValue: NO_PARAMS })
    : computed(() => NO_PARAMS);
  private readonly formScreen = viewChild(KeelFormScreenComponent);
  private readonly wizard = viewChild(KeelWizardComponent);
  private readonly action = viewChild(KeelActionComponent);
  private readonly outlet = viewChild(NgComponentOutlet);
  private readonly shownDetail = viewChild<KeelScreenComponent>(KeelScreenComponent);
  private readonly aside = viewChild(KeelAsideComponent);
  private readonly detail = computed((): KeelScreenComponent | undefined =>
    this.aside()?.leaving() === true ? undefined : this.shownDetail(),
  );
  private readonly content = inject(KEEL_ASIDE_CONTENT, { optional: true });
  private readonly inside = computed(() => this.beside() && this.content !== null);
  private readonly tabNumber = this.route
    ? toSignal(this.route.queryParamMap.pipe(map((query) => query.get(TAB_PARAM))), {
        initialValue: null,
      })
    : computed(() => null);
  private readonly parked = signal(false);
  protected readonly vanished = signal(false);
  private finishedParked = false;
  private readonly viewNavigation = screenNavigation(
    this.navigation,
    () => this.parked(),
    () => (this.finishedParked = true),
  );

  readonly screenParams = computed(() => {
    const given = this.params();
    return isObject(given) ? given : this.query();
  });

  private readonly resolvedParams = computed(() => withoutSelection(this.screenParams()), {
    equal: sameParams,
  });
  protected readonly selected = computed(() => selectionOf(this.screenParams()));
  protected readonly at = computed(() => this.screenParams()[AT_PARAM]);
  protected readonly placesAside = computed(() => {
    const ui = this.descriptor().ui;
    const detail = ui?.layout ? null : (ui?.detail ?? null);
    if (detail === null || !this.routed()) {
      return false;
    }
    const view = viewOf(this.views, detail.screen);
    return view === undefined ? !this.boot.views().includes(detail.screen) : view.aside === true;
  });
  protected readonly closable = computed(() => {
    const phase = this.state().phase;
    return (
      (phase !== 'screen' && phase !== 'unselected') ||
      !this.routed() ||
      (this.workspace?.canLeave() ?? true)
    );
  });

  readonly state = toSignal(
    combineLatest([
      toObservable(this.func),
      toObservable(this.resolvedParams),
      toObservable(this.tabNumber),
    ]).pipe(switchMap(([func, params]) => this.watched(func, params))),
    { initialValue: LOADING },
  );

  private readonly screen = computed(() => {
    const state = this.state();
    if (state.phase !== 'screen') {
      throw new TypeError(`the screen ${this.func()} has no descriptor`);
    }
    return state;
  });
  protected readonly view = computed(() => {
    const state = this.state();
    if (state.phase !== 'view') {
      throw new TypeError(`the screen ${this.func()} is not a view`);
    }
    return state;
  });
  protected readonly descriptor = computed(() => this.screen().descriptor);
  protected readonly typedParams = computed(() => this.screen().params);
  protected readonly layout = computed(() => this.descriptor().ui?.layout ?? null);
  protected readonly failure = computed(() => {
    const state = this.state();
    if (state.phase !== 'failed') {
      throw new TypeError(`the screen ${this.func()} did not fail`);
    }
    return state.error;
  });
  protected readonly off = computed(() => {
    const state = this.state();
    if (state.phase !== 'off') {
      throw new TypeError(`the screen ${this.func()} is not turned off`);
    }
    const { error, openable } = state;
    return {
      title: this.i18n.t(COMPONENT_OFF_TITLE_KEY, error.params),
      text: openable ? this.i18n.t(COMPONENT_OFF_TEXT_KEY) : this.i18n.t(error.key, error.params),
      action: openable ? this.i18n.t(COMPONENT_OFF_OPEN_KEY) : null,
    };
  });
  protected readonly notFoundTitle = computed(() => this.i18n.t(NOT_FOUND_KEY));
  protected readonly message = computed(() => {
    const error = this.failure();
    return this.i18n.t(error.key, error.params);
  });
  protected readonly described = computed(() => describeError(this.i18n, this.failure()));
  protected readonly missingText = computed(() => {
    const state = this.state();
    const product = state.phase === 'missing' ? state.product : '';
    const named = this.boot.products().find((entry) => entry.id === product);
    return this.i18n.t(VIEW_MISSING_KEY, {
      view: this.func(),
      product: named === undefined ? product : this.i18n.t(named.name),
    });
  });
  protected readonly unsupportedText = computed(() =>
    this.i18n.t(SCREEN_UNSUPPORTED_KEY, { kind: this.descriptor().kind }),
  );

  protected readonly unselectedText = computed(() => this.i18n.t(NOTHING_SELECTED_KEY));
  protected readonly backLabel = computed(() => this.i18n.t(BACK_KEY));

  protected readonly heading = computed(() => {
    const state = this.state();
    const descriptor = 'descriptor' in state ? state.descriptor : null;
    const own = descriptor?.ui?.title ?? ('view' in state ? state.view.title : undefined) ?? null;
    const loaded = state.phase === 'screen' || state.phase === 'view';
    const title = loaded ? titleKeyOf(this.boot.menu(), this.func(), own) : own;
    return title === null ? null : this.i18n.t(title);
  });
  protected readonly failedHeading = computed(() => {
    const state = this.state();
    if (state.phase !== 'failed') {
      return null;
    }
    switch (state.error.code) {
      case 'not_found':
        return this.notFoundTitle();
      case 'forbidden':
        return this.i18n.t(FORBIDDEN_TITLE_KEY);
      default:
        return null;
    }
  });

  constructor() {
    effect(() => {
      if (this.vanished() && !this.parked()) {
        untracked(() => {
          this.vanished.set(false);
          this.goAfter();
        });
      }
    });
    const cover = inject(KeelAsideCover);
    inject(DestroyRef).onDestroy(
      cover.report(
        computed(() => !this.parked() && this.holdsPanel()),
        computed(() => !this.parked() && (this.holdsPanel() || this.aside()?.leaving() === true)),
      ),
    );
    effect(() => {
      if (this.parked()) {
        return;
      }
      const state = this.state();
      const off = state.phase === 'off' ? String(state.error.params?.['name']) : null;
      const failed = this.failedHeading();
      const loaded = state.phase === 'screen' || state.phase === 'view';
      const func = this.func();
      const title = off ?? failed ?? this.heading() ?? (loaded ? func : null);
      if (title !== null && this.inside()) {
        untracked(() => this.content?.named(title));
      }
      const active = this.workspace?.activeId() ?? null;
      if (title !== null && active !== null && this.depth === 0) {
        untracked(() => {
          if (off === null) {
            this.workspace?.retitle(func, title, failed !== null);
          } else {
            this.workspace?.retitle(func, title, true, true);
          }
        });
      }
    });
  }

  unsaved(): boolean {
    const view: unknown = this.outlet()?.componentInstance;
    return (
      (isKeelUnsaved(view) && view.unsaved()) ||
      [this.formScreen(), this.wizard(), this.action(), this.detail()].some(
        (part) => part?.unsaved() === true,
      )
    );
  }

  holdsPanel(): boolean {
    return this.aside()?.holds() === true;
  }

  park(): void {
    this.parked.set(true);
  }

  resume(): void {
    this.parked.set(false);
  }

  spent(): boolean {
    return this.finishedParked || this.aside()?.spent() === true;
  }

  protected openComponents(): void {
    void this.router.navigateByUrl(this.navigation.url({ screen: COMPONENTS_SCREEN, params: {} }));
  }

  protected finish(envelope: Saved): void {
    this.done.emit(envelope);
    if (!this.routed() && !this.inside()) {
      return;
    }
    if (isTaskRef(envelope.data)) {
      this.viewNavigation.leave();
      return;
    }
    const descriptor = this.descriptor();
    if (noticeOf(descriptor, envelope.data).length === 0) {
      const action = this.i18n.t(descriptor.ui?.title ?? descriptor.name);
      this.toasts.success(this.i18n.t(DONE_KEY, { action }));
    }
    if (onceOf(descriptor, envelope.data).length === 0) {
      this.viewNavigation.leave();
    }
  }

  protected readonly arrival = (): Arrival =>
    this.afterScreen() === null
      ? 'run'
      : arrivalOf(this.router, this.followed.running(this.func()));

  protected succeed(envelope: Saved): void {
    this.done.emit(envelope);
    if (this.afterScreen() === null) {
      return;
    }
    const descriptor = this.descriptor();
    if (noticeOf(descriptor, envelope.data).length === 0) {
      const action = routeAction(descriptor, {});
      const label = this.i18n.t(labelKeyOf(descriptor, action));
      this.toasts.success(successText(this.i18n, descriptor, action, label, envelope.data));
    }
    if (onceOf(descriptor, envelope.data).length === 0) {
      this.goAfter();
    }
  }

  protected begun(envelope: Saved): void {
    this.done.emit(envelope);
    if (this.afterScreen() !== null) {
      this.goAfter();
    } else if (this.routed() || this.inside()) {
      this.viewNavigation.leave();
    }
  }

  protected goAfter(): void {
    const screen = this.afterScreen();
    if (screen !== null) {
      void this.viewNavigation.replace({ screen, params: {} });
    }
  }

  protected readonly confirmDismiss = (): boolean | Promise<boolean> =>
    (this.depth > 0 && !this.inside()) ||
    !this.unsaved() ||
    (this.workspace?.confirmDiscard?.() ?? true);

  protected readonly confirmPick = (): boolean | Promise<boolean> =>
    this.detail()?.unsaved() !== true || (this.workspace?.confirmDiscard?.() ?? true);

  protected dismiss(): void {
    this.closed.emit();
    if (this.routed() || this.inside()) {
      this.viewNavigation.leave();
    }
  }

  protected afterScreen(): string | null {
    return this.routed() ? (this.descriptor().ui?.after?.function ?? null) : null;
  }

  private routed(): boolean {
    return this.depth === 0 && !isObject(this.params()) && this.route !== null;
  }

  protected select(id: string): void {
    if (isObject(this.params()) || this.route === null) {
      return;
    }
    this.workspace?.agree?.();
    void this.router.navigate([], {
      relativeTo: this.route,
      queryParams: { [SELECTED_PARAM]: id },
      queryParamsHandling: 'merge',
    });
  }

  private watched(func: string, params: Record<string, unknown>): Observable<ScreenState> {
    const relisted = this.viewNames.pipe(
      map((names) => names.includes(func)),
      startWith(this.boot.views().includes(func)),
      distinctUntilChanged(),
      skip(1),
    );
    return merge(this.client.metaChanged, relisted).pipe(
      startWith(null),
      switchMap(() => this.resolve(func, params)),
      scan((held: ScreenState, next: ScreenState) => this.kept(held, next), LOADING),
      startWith(LOADING),
    );
  }

  private kept(held: ScreenState, next: ScreenState): ScreenState {
    if (held.phase === 'loading' || held.phase === 'off') {
      return next;
    }
    if (held.phase === 'failed' && next.phase === 'view') {
      return next;
    }
    return next.phase === 'off' && !this.unsaved() ? next : held;
  }

  private refused(error: CallError): Observable<ScreenState> {
    if (error.key !== COMPONENT_OFF_ERROR_KEY) {
      return of<ScreenState>({ phase: 'failed', error });
    }
    return from(this.descriptors.list()).pipe(
      map((index) => index.some((entry) => entry.name === COMPONENTS_SCREEN)),
      catchError(() => of(false)),
      map((openable): ScreenState => ({ phase: 'off', error, openable })),
    );
  }

  private resolve(func: string, params: Record<string, unknown>): Observable<ScreenState> {
    const view = viewOf(this.views, func);
    if (this.boot.views().includes(func)) {
      return of<ScreenState>(
        view === undefined
          ? { phase: 'missing', product: productOf(this.boot.payload(), func) }
          : this.mount(view, params),
      );
    }
    return from(this.descriptors.get(func)).pipe(
      map((descriptor): ScreenState =>
        view === undefined
          ? this.shown(func, descriptor, params)
          : this.mount(view, params, descriptor),
      ),
      catchError((error: unknown) =>
        this.refused(error instanceof KeelCallError ? error.error : unreachable(error)),
      ),
    );
  }

  private shown(
    func: string,
    descriptor: Descriptor,
    params: Record<string, unknown>,
  ): ScreenState {
    const passed = passedSelection(func, descriptor, params, this.location.getState());
    const { fields, keys } = passed;
    const typed = typedParams(passed.params, descriptor.params);
    if (fields.length === 0) {
      return { phase: 'screen', descriptor, params: typed };
    }
    if (keys === null) {
      return { phase: 'unselected', descriptor };
    }
    for (const field of fields) {
      typed[field] = keys;
    }
    return {
      phase: 'screen',
      descriptor: holdingSelection(descriptor, fields, keys),
      params: typed,
    };
  }

  private mount(
    view: KeelView,
    params: Record<string, unknown>,
    descriptor?: Descriptor,
  ): ScreenState {
    const context: KeelViewContext = {
      params,
      client: this.client,
      principal: this.boot.principal(),
      tabs: this.tabs,
    };
    if (descriptor !== undefined) {
      context.descriptor = descriptor;
    }
    return {
      phase: 'view',
      view,
      injector: viewInjector(
        context,
        Injector.create({
          parent: this.injector,
          providers: [{ provide: KeelNavigation, useValue: this.viewNavigation }],
        }),
      ),
      descriptor: descriptor ?? null,
    };
  }
}
