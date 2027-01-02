import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  KeelClient,
  KeelEvents,
  KeelI18n,
  TASK_GET,
  type TaskDetail,
} from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import {
  INVALIDATE_DEBOUNCE_MS,
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  maskMatches,
  type ScreenTarget,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxModalService,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxSkeletonComponent,
  PhxToastService,
  type PhxModalRef,
} from '@globalart/phoenix-ui';
import { auditTime, filter, fromEvent } from 'rxjs';
import {
  APP_CATALOG,
  APP_EVENTS,
  APP_GET,
  APP_RETRY,
  HOSTING_CATALOG,
  HOSTING_SHOW,
  ID_PARAM,
  KEYS,
  STACK_GET,
  appName,
  certificateView,
  stateView,
  type AppLeft,
  type AppLimit,
  type AppOffer,
  type AppRemoval,
  type AppShown,
  type RemovalKind,
  type StackMember,
  type StackShown,
} from './apps';
import { AppIconComponent } from './icon.component';
import { AppInstalledComponent } from './installed.component';
import { AppKeptComponent } from './kept.component';
import { AppPasswordComponent, type PasswordData } from './password-window.component';
import { AppProgressComponent } from './progress.component';
import { AppRemoveComponent, type RemoveData } from './remove-window.component';
import {
  NOT_FOUND_CODE,
  PASSWORD_DIALOG,
  REMOVE_DIALOG,
  UNAVAILABLE_CODE,
  answerTo,
  concernsApp,
  phaseOf,
  pollDelay,
} from './show';

const SECURE = 'https://';

interface Leaving {
  app: string;
  left: AppLeft[];
}

@Component({
  selector: 'panel-app-show',
  imports: [
    AppIconComponent,
    AppInstalledComponent,
    AppKeptComponent,
    AppProgressComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxSkeletonComponent,
  ],
  template: `
    @if (shown(); as app) {
      <phx-page-header compact [title]="name()" leading="back" (leadingClick)="leave()">
        <panel-app-icon phxTitleSuffix class="logo" [app]="app.app" />
        <span phxTitleSuffix class="domain">{{ app.domain }}</span>
        @if (state(); as line) {
          <span phxTitleSuffix class="state state--narrow" [attr.data-tone]="line.tone">
            {{ line.text }}
          </span>
        }
        @if (state(); as line) {
          <span phxActions class="state state--wide" [attr.data-tone]="line.tone">
            {{ line.text }}
          </span>
        }

        @if (phase() === 'running' && opens()) {
          <a
            phxToolbar
            phxButton="primary"
            rounded
            icon="external-link"
            class="open"
            target="_blank"
            rel="noopener noreferrer"
            [href]="app.url"
          >
            {{ t(keys.open) }}
          </a>
        }
        @if (phase() === 'running' && !opens()) {
          <button
            phxToolbar
            phxButton="primary"
            rounded
            type="button"
            icon="external-link"
            class="open"
            disabled
            [title]="t(keys.openWaits)"
          >
            {{ t(keys.open) }}
          </button>
        }
        @if (phase() === 'running' && opens() && signIn()) {
          <a
            phxToolbar
            phxButton
            rounded
            icon="log-in"
            class="sign-in"
            target="_blank"
            rel="noopener noreferrer"
            [href]="signIn()"
          >
            {{ t(keys.signIn) }}
          </a>
        }
        @if (phase() === 'running' && !opens()) {
          <button
            phxToolbar
            phxButton
            rounded
            type="button"
            icon="log-in"
            class="sign-in"
            disabled
            [title]="t(keys.openWaits)"
          >
            {{ t(keys.signIn) }}
          </button>
        }
        @if (phase() === 'running' && app.stack) {
          <button
            phxToolbar
            phxButton
            rounded
            type="button"
            icon="blocks"
            class="stack"
            (click)="openStack()"
          >
            {{ t(keys.stack) }}
          </button>
        }
        @if (phase() === 'progress' && app.state === 'failed' && app.canRetry) {
          <button
            phxToolbar
            phxButton="primary"
            rounded
            type="button"
            icon="rotate-cw"
            class="retry"
            [loading]="retrying()"
            [disabled]="retrying()"
            (click)="retry()"
          >
            {{ t(keys.retry) }}
          </button>
        }
        @if (phase() === 'kept' && app.canRetry) {
          <button
            phxToolbar
            phxButton="primary"
            rounded
            type="button"
            icon="rotate-cw"
            class="bring-back"
            [loading]="retrying()"
            [disabled]="retrying()"
            (click)="retry()"
          >
            {{ t(keys.keptBack) }}
          </button>
        }
        @if (phase() === 'unremoved' && app.canRemove) {
          <button
            phxToolbar
            phxButton="primary"
            rounded
            type="button"
            icon="trash-2"
            class="remove-again"
            (click)="askRemoval(app.removal ?? null)"
          >
            {{ t(keys.unremovedAgain) }}
          </button>
        }
        @if (app.state === 'failed' && app.task) {
          <button
            phxToolbar
            phxButton
            rounded
            type="button"
            icon="file-text"
            class="log"
            (click)="openLog(app.task.id)"
          >
            {{ t(keys.log) }}
          </button>
        }
        @if ((phase() === 'running' || phase() === 'progress') && app.canRemove) {
          <button
            phxToolbar
            phxButton
            rounded
            type="button"
            icon="trash-2"
            class="remove"
            (click)="askRemoval(null)"
          >
            {{ t(keys.removeApp) }}
          </button>
        }
        @if (phase() === 'kept' && app.canRemove) {
          <button
            phxToolbar
            phxButton
            rounded
            type="button"
            icon="trash-2"
            class="erase"
            (click)="askRemoval('data')"
          >
            {{ t(keys.keptErase) }}
          </button>
        }
      </phx-page-header>

      @if (failure(); as error) {
        <phx-banner class="stale" status="danger">
          {{ describe(error) }}
          <button phxBannerActions phxButton type="button" (click)="load()">
            {{ t(retryKey) }}
          </button>
        </phx-banner>
      }

      @switch (phase()) {
        @case ('progress') {
          <panel-app-progress [shown]="app" [operation]="operation()" />
        }
        @case ('running') {
          <panel-app-installed
            [shown]="app"
            [limits]="limits() ?? []"
            [members]="members()"
            (password)="askPassword()"
          />
        }
        @case ('kept') {
          <panel-app-kept [shown]="app" />
        }
        @case ('removing') {
          <phx-banner class="removing" status="info" [title]="t(keys.stateRemoving)">
            {{ t(keys.removingText) }}
          </phx-banner>
          <phx-panel>
            <div class="waiting"><phx-loader [size]="24" /></div>
          </phx-panel>
        }
        @case ('unremoved') {
          <phx-banner class="unremoved" status="danger" [title]="t(keys.unremovedTitle)">
            {{ app.error?.text }}
          </phx-banner>
        }
      }
    } @else if (failure(); as error) {
      @if (error.code === 'not_found') {
        <phx-not-found
          [title]="describe(error)"
          [actionLabel]="t(keys.title)"
          (action)="toCatalog()"
        />
      } @else {
        <phx-panel>
          <phx-error [text]="describe(error)" [retryLabel]="t(retryKey)" (retry)="load()" />
        </phx-panel>
      }
    } @else {
      <phx-panel class="loading">
        <phx-skeleton width="40%" height="24px" />
        <phx-skeleton width="90%" height="14px" />
        <phx-skeleton width="70%" height="14px" />
      </phx-panel>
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
    phx-banner {
      display: block;
    }
    .loading phx-skeleton {
      display: block;
      margin-bottom: 12px;
    }
    .waiting {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .logo {
      order: -1;
    }
    phx-page-header ::ng-deep .heading {
      align-items: center;
    }
    phx-page-header ::ng-deep .leading {
      order: -2;
    }
    .domain {
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .state {
      display: inline-flex;
      gap: 8px;
      align-items: center;
      white-space: nowrap;
    }
    .state::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .state[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .state[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .state[data-tone='info']::before {
      background-color: var(--phx-info);
    }
    .state--wide {
      min-height: var(--phx-control-height);
    }
    .state--narrow {
      display: none;
    }
    @media (max-width: 640px) {
      phx-page-header ::ng-deep .heading {
        flex-wrap: wrap;
      }
      .domain {
        flex-basis: 100%;
      }
      .state--wide {
        display: none;
      }
      .state--narrow {
        display: inline-flex;
        flex-basis: 100%;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppsShowComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly modals = inject(PhxModalService);
  private readonly toasts = inject(PhxToastService);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly document = inject(DOCUMENT);
  private readonly context = injectKeelViewContext();
  private readonly id = String(this.context.params[ID_PARAM] ?? '');

  private reading: Promise<void> | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private outdated = false;
  private missed = false;
  private gone = false;
  private named = false;
  private leaving: Leaving | null = null;
  private passwordWindow: PhxModalRef | null = null;
  private removeWindow: PhxModalRef | null = null;

  protected readonly keys = KEYS;
  protected readonly retryKey = RETRY_KEY;
  protected readonly shown = signal<AppShown | null>(null);
  protected readonly failure = signal<CallError | null>(null);
  protected readonly operation = signal<TaskDetail | null>(null);
  protected readonly members = signal<StackMember[] | null>(null);
  protected readonly limits = signal<AppLimit[] | null>(null);
  protected readonly retrying = signal(false);

  protected readonly name = computed(() => appName(this.shown()?.app ?? ''));
  protected readonly phase = computed(() => {
    const shown = this.shown();
    return shown === null ? null : phaseOf(shown);
  });
  protected readonly opens = computed(() => certificateView(this.shown()?.certificate).opens);
  protected readonly signIn = computed(() => {
    const address = this.shown()?.signIn;
    return this.opens() && address?.startsWith(SECURE) ? address : null;
  });
  protected readonly state = computed(() => {
    const shown = this.shown();
    if (shown === null) {
      return null;
    }
    const { tone, word, note } = stateView(shown);
    const text = this.t(word);
    const hint = note?.key === KEYS.stateByHand ? ` · ${this.t(note.key)}` : '';
    return { tone, text: `${text}${hint}` };
  });

  constructor() {
    void this.load();
    inject(KeelEvents)
      .dataInvalidate$.pipe(
        filter((event) => maskMatches(APP_EVENTS, event.type) && concernsApp(event.data, this.id)),
        auditTime(INVALIDATE_DEBOUNCE_MS),
        takeUntilDestroyed(),
      )
      .subscribe(() => void this.load());
    fromEvent(this.document, 'visibilitychange')
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        if (!this.document.hidden && this.missed) {
          this.missed = false;
          void this.load();
        }
      });
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.load());
    inject(DestroyRef).onDestroy(() => {
      this.stop();
      this.passwordWindow?.close();
      this.removeWindow?.close();
    });
  }

  load(): Promise<void> {
    if (this.gone) {
      return Promise.resolve();
    }
    this.outdated = true;
    this.reading ??= this.drain();
    return this.reading;
  }

  protected async retry(): Promise<void> {
    if (this.retrying()) {
      return;
    }
    this.retrying.set(true);
    const answer = await answerTo(
      this.client,
      APP_RETRY,
      { id: this.id },
      { idempotencyKey: newIdempotencyKey() },
    );
    this.retrying.set(false);
    if (!answer.ok) {
      this.toasts.danger(describeError(this.i18n, answer.error), { title: this.name() });
    }
    await this.load();
  }

  protected askPassword(): void {
    this.passwordWindow = this.modals.open<AppPasswordComponent, PasswordData, void>(
      AppPasswordComponent,
      {
        key: PASSWORD_DIALOG,
        title: this.t(KEYS.passwordTitle),
        width: 520,
        closeOnEscape: false,
        closeOnBackdrop: false,
        data: {
          client: this.client,
          id: this.id,
          signIn: this.signIn(),
          claimed: () => void this.load(),
        },
      },
    );
  }

  protected askRemoval(fixed: RemovalKind | null): void {
    const shown = this.shown();
    if (shown === null) {
      return;
    }
    const app = this.name();
    this.removeWindow = this.modals.open<AppRemoveComponent, RemoveData, void>(AppRemoveComponent, {
      key: REMOVE_DIALOG,
      title: this.t(KEYS.removeTitle),
      width: 560,
      data: {
        client: this.client,
        id: this.id,
        app,
        domain: shown.domain,
        dnsRecord: shown.dnsRecord,
        kept: shown.state === 'kept',
        fixed,
        removed: (removal, withData) => this.removalStarted(app, removal, withData),
      },
    });
  }

  protected openStack(): void {
    const stack = this.shown()?.stack;
    if (stack) {
      void this.navigation.screen({ screen: STACK_GET, params: { id: stack } });
    }
  }

  protected openLog(task: string): void {
    void this.navigation.screen({ screen: TASK_GET, params: { id: task } });
  }

  protected toCatalog(): void {
    void this.navigation.replace(this.catalog());
  }

  protected leave(): void {
    if (this.workspace !== null && !this.workspace.canLeave()) {
      this.toCatalog();
      return;
    }
    this.navigation.leave();
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected t(key: string): string {
    return this.i18n.t(key, { app: this.name(), domain: this.shown()?.domain ?? '' });
  }

  private catalog(): ScreenTarget {
    return { screen: HOSTING_CATALOG, params: {} };
  }

  private async drain(): Promise<void> {
    clearTimeout(this.timer);
    try {
      while (this.outdated && !this.gone) {
        this.outdated = false;
        await this.read();
      }
    } finally {
      this.reading = null;
    }
    this.schedule();
  }

  private schedule(): void {
    clearTimeout(this.timer);
    const shown = this.shown();
    const delay = shown === null ? null : pollDelay(shown);
    if (this.gone || delay === null) {
      return;
    }
    this.timer = setTimeout(() => {
      if (this.document.hidden) {
        this.missed = true;
        return;
      }
      void this.load();
    }, delay);
  }

  private stop(): void {
    this.gone = true;
    clearTimeout(this.timer);
  }

  private async read(): Promise<void> {
    const answer = await answerTo<AppShown>(this.client, APP_GET, { id: this.id });
    if (this.gone) {
      return;
    }
    if (!answer.ok) {
      this.refused(answer.error);
      return;
    }
    this.failure.set(null);
    this.shown.set(answer.data);
    if (!this.named) {
      this.named = true;
      this.workspace?.retitle(HOSTING_SHOW, this.name(), false, true);
    }
    await this.readAround(answer.data);
  }

  private refused(error: CallError): void {
    const shown = this.shown();
    if (error.code === NOT_FOUND_CODE) {
      const isRemoved = this.leaving !== null || shown?.state === 'removing';
      const title = this.i18n.t(KEYS.removeGone, { app: this.leaving?.app ?? this.name() });
      this.shown.set(null);
      this.failure.set(error);
      if (isRemoved) {
        this.removed(title);
      }
      return;
    }
    if (error.code !== UNAVAILABLE_CODE || shown === null) {
      this.failure.set(error);
    }
  }

  private removed(title: string): void {
    const names = (this.leaving?.left ?? []).map((left) => left.name).join(', ');
    this.stop();
    if (names === '') {
      this.toasts.success(title);
    } else {
      this.toasts.success(this.i18n.t(KEYS.removeLeft, { names }), { title });
    }
    void this.navigation.replace(this.catalog());
  }

  private removalStarted(app: string, removal: AppRemoval, withData: boolean): void {
    this.leaving = withData ? { app, left: removal.left } : null;
    void this.load();
  }

  private async readAround(shown: AppShown): Promise<void> {
    await this.readOperation(shown);
    await this.readWork(shown);
  }

  private async readOperation(shown: AppShown): Promise<void> {
    if (!shown.operation) {
      this.operation.set(null);
      return;
    }
    const answer = await answerTo<TaskDetail>(this.client, TASK_GET, { id: shown.operation.id });
    this.operation.set(answer.ok ? answer.data : null);
  }

  private async readWork(shown: AppShown): Promise<void> {
    if (shown.state !== 'running' || !shown.stack) {
      this.members.set(null);
      return;
    }
    if (this.limits() === null) {
      const catalog = await answerTo<AppOffer[]>(this.client, APP_CATALOG, {});
      if (catalog.ok) {
        this.limits.set(catalog.data.find((offer) => offer.id === shown.app)?.limits ?? []);
      }
    }
    const stack = await answerTo<StackShown>(this.client, STACK_GET, { id: shown.stack });
    this.members.set(stack.ok ? stack.data.containers : null);
  }
}
