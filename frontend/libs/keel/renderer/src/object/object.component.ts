import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import { KeelBoot, KeelClient, KeelEvents, KeelI18n } from '@globalart/keel/client';
import { isObject, unreachable } from '@globalart/keel/forms';
import type { Action, CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  PhxButtonComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import {
  EMPTY,
  catchError,
  combineLatest,
  defer,
  exhaustMap,
  filter,
  map,
  of,
  repeat,
  scan,
  startWith,
  switchMap,
  tap,
  type Observable,
} from 'rxjs';
import { KeelFollowedActions } from '../action/arrival';
import { withFacts } from '../action/facts';
import { KeelActionRunner, labelKeyOf, lacksScreenParams, type Row } from '../action/runner';
import {
  appearanceOf,
  iconOf,
  isHidden,
  screenParamsOf,
  toolbarActionsOf,
  type RowScope,
} from '../list/actions';
import { concerns, invalidations } from '../list/invalidate';
import { RETRY_KEY, describeError } from '../messages';
import { KeelNavigation } from '../navigation';
import { keelPagePath } from '../path';
import { KeelPropsComponent } from './props.component';

export type ObjectState =
  { phase: 'loading' } | { phase: 'loaded'; data: unknown } | { phase: 'failed'; error: CallError };

const LOADING: ObjectState = { phase: 'loading' };
const NO_ROW: Row = {};

@Component({
  selector: 'keel-object',
  imports: [
    PhxPageHeaderComponent,
    PhxButtonComponent,
    PhxPanelComponent,
    PhxLoaderComponent,
    PhxErrorComponent,
    KeelPropsComponent,
  ],
  template: `
    @if (title(); as title) {
      <phx-page-header compact [title]="title" [prefix]="path()">
        @for (action of toolbar(); track action.id) {
          <button
            phxActions
            [phxButton]="appearanceOf(action)"
            type="button"
            [icon]="iconOf(action)"
            [disabled]="unresolved(action)"
            [attr.data-action]="action.id"
            (click)="run(action)"
          >
            {{ labelOf(action) }}
          </button>
        }
      </phx-page-header>
    }
    <phx-panel>
      @switch (state().phase) {
        @case ('loading') {
          <div class="loading"><phx-loader [size]="24" /></div>
        }
        @case ('failed') {
          <phx-error [text]="message()" [retryLabel]="retryLabel()" (retry)="retry()" />
        }
        @case ('loaded') {
          <keel-props listed [descriptor]="descriptor()" [data]="data()" />
        }
      }
    </phx-panel>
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
      gap: 16px;
    }
  `,
  host: {
    '[attr.data-object]': 'descriptor().name',
    '[attr.data-phase]': 'state().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelObjectComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly params = input<Record<string, unknown>>({});
  readonly leaves = input(false);

  readonly gone = output<void>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly boot = inject(KeelBoot);
  private readonly runner = inject(KeelActionRunner);
  private readonly navigation = inject(KeelNavigation);
  private readonly attempt = signal(0);
  private readonly changed = invalidations(
    inject(KeelEvents).dataInvalidate$,
    () => this.descriptor().ui?.invalidate_on ?? [],
  );
  private shown: Record<string, unknown> | null = null;

  readonly state = toSignal(
    combineLatest([
      toObservable(this.descriptor),
      toObservable(this.params),
      toObservable(this.attempt),
    ]).pipe(
      switchMap(([descriptor, params]) =>
        rereading(this.changed, () => this.read(descriptor, params)).pipe(
          startWith(LOADING),
          scan((shown, next) => this.kept(shown, next, params)),
        ),
      ),
    ),
    { initialValue: LOADING },
  );

  protected readonly data = computed(() => {
    const state = this.state();
    return state.phase === 'loaded' ? state.data : null;
  });
  protected readonly message = computed(() => {
    const state = this.state();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  });
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly title = computed(() => {
    const title = this.descriptor().ui?.title ?? null;
    return title === null ? null : this.i18n.t(title);
  });
  protected readonly path = keelPagePath(
    () => this.descriptor().name,
    () => this.title() ?? '',
  );
  protected readonly toolbar = computed(() => {
    const state = this.state();
    if (state.phase !== 'loaded') {
      return [];
    }
    const row = isObject(state.data) ? state.data : NO_ROW;
    const scope = this.scope();
    return toolbarActionsOf(this.descriptor()).filter((action) => !isHidden(action, row, scope));
  });

  private readonly scope = computed<RowScope>(() => {
    const principal = this.boot.principal();
    return {
      principal: principal === null ? null : { level: principal.level },
      params: this.params(),
    };
  });

  constructor() {
    inject(KeelFollowedActions)
      .ended$.pipe(
        filter((func) => concerns(this.descriptor(), func)),
        takeUntilDestroyed(),
      )
      .subscribe(() => this.retry());
  }

  retry(): void {
    this.attempt.update((count) => count + 1);
  }

  run(action: Action): void {
    if (action.role === 'refresh') {
      this.retry();
      return;
    }
    const screen = action.screen ?? null;
    if (screen !== null) {
      const params = screenParamsOf(this.descriptor(), action, this.params());
      void this.navigation.screen(withFacts(this.i18n, { screen, params }, this.data()));
      return;
    }
    if (action.function) {
      void this.runner
        .run({
          descriptor: this.descriptor(),
          action,
          screen: this.params(),
          named: nameIn(this.data()),
        })
        .then((outcome) => {
          if (outcome?.ok) {
            this.retry();
          }
        });
    }
  }

  private read(descriptor: Descriptor, params: Record<string, unknown>): Observable<ObjectState> {
    return this.client.call(descriptor.name, params).pipe(
      map((envelope): ObjectState => settle(envelope)),
      catchError((error: unknown) =>
        of<ObjectState>({ phase: 'failed', error: unreachable(error) }),
      ),
      tap((state) => this.noticed(state, params)),
    );
  }

  private noticed(state: ObjectState, params: Record<string, unknown>): void {
    if (state.phase === 'loaded') {
      this.shown = params;
    } else if (
      state.phase === 'failed' &&
      state.error.code === 'not_found' &&
      this.shown === params
    ) {
      this.gone.emit();
    }
  }

  private kept(
    shown: ObjectState,
    next: ObjectState,
    params: Record<string, unknown>,
  ): ObjectState {
    if (next.phase !== 'failed' || next.error.code === 'forbidden') {
      return next;
    }
    if (next.error.code === 'not_found') {
      return this.leaves() && this.shown === params ? shown : next;
    }
    return shown.phase === 'loaded' ? shown : next;
  }

  protected unresolved(action: Action): boolean {
    return lacksScreenParams(action, this.params());
  }

  protected labelOf(action: Action): string {
    return this.i18n.t(labelKeyOf(this.descriptor(), action));
  }

  protected readonly appearanceOf = appearanceOf;
  protected readonly iconOf = iconOf;
}

function rereading<T>(changes: Observable<unknown>, read: () => Observable<T>): Observable<T> {
  return defer(() => {
    let stale = false;
    const fresh = defer(() => {
      stale = false;
      return read();
    });
    return changes.pipe(
      startWith(null),
      tap(() => (stale = true)),
      exhaustMap(() => fresh.pipe(repeat({ delay: () => (stale ? of(null) : EMPTY) }))),
    );
  });
}

function nameIn(data: unknown): string | null {
  const name = isObject(data) ? data['name'] : null;
  return typeof name === 'string' ? name : null;
}

function settle(envelope: Envelope): ObjectState {
  return envelope.ok
    ? { phase: 'loaded', data: envelope.data }
    : { phase: 'failed', error: envelope.error };
}
