import { Location } from '@angular/common';
import {
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  untracked,
  viewChild,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { Router, RouterOutlet } from '@angular/router';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
  KeelRestart,
  SU_ENDED_KEY,
} from '@globalart/keel/client';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import {
  PHX_LABELS,
  PhxButtonComponent,
  PhxConfirmService,
  PhxDrawerService,
  PhxErrorComponent,
  PhxFullscreenLayoutComponent,
  PhxLoaderComponent,
  PhxModalService,
  PhxThemeService,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { HOME_URL, KeelStartup, authRoute, loginUrl } from './guard';
import { KeelKeptDialogs } from './kept-dialogs';
import { applyBrand } from './layout/theme';
import { KeelPersonZone } from './person-zone';
import { KeelWorkspace } from './workspace/workspace';

export const BOOT_FAILED_KEY = 'keel.shell.boot_failed';
export const RESTART_TITLE_KEY = 'keel.shell.restart.title';
export const RESTART_LOST_KEY = 'keel.shell.restart.lost';
export const RESTART_TEXT_KEY = 'keel.shell.restart.text';
export const RESTART_STALLED_KEY = 'keel.shell.restart.stalled';

const NOT_FOUND = 'not_found';
const SPINNER_SIZE = 40;

function present(dialog: HTMLDialogElement, visible: boolean): void {
  if (visible && !dialog.open) {
    dialog.showModal();
  } else if (!visible && dialog.open) {
    dialog.close();
  }
}

@Component({
  selector: 'keel-shell',
  imports: [
    RouterOutlet,
    PhxButtonComponent,
    PhxFullscreenLayoutComponent,
    PhxLoaderComponent,
    PhxErrorComponent,
  ],
  template: `
    @switch (startup.state()) {
      @case ('ready') {
        <router-outlet />
      }
      @case ('failed') {
        <phx-fullscreen-layout>
          <phx-error [text]="failedText()" [retryLabel]="labels.retry" (retry)="retry()" />
        </phx-fullscreen-layout>
      }
      @default {
        <phx-fullscreen-layout>
          <div class="loading" role="status">
            <phx-loader [size]="24" [label]="labels.loading" />
          </div>
        </phx-fullscreen-layout>
      }
    }
    <dialog
      #cover
      class="cover"
      aria-labelledby="keel-restart-title"
      (cancel)="$event.preventDefault()"
      (close)="keepOpen()"
    >
      @if (restart.visible()) {
        <div class="notice">
          <span class="spinner" aria-hidden="true">
            <phx-loader [size]="spinnerSize" [label]="coverTitle()" />
          </span>
          <h2 id="keel-restart-title" class="title">{{ coverTitle() }}</h2>
          <p class="text" role="status" aria-live="polite">{{ coverText() }}</p>
          @if (restart.stalled()) {
            <button phxButton="primary" type="button" icon="refresh-cw" (click)="restart.retry()">
              {{ labels.retry }}
            </button>
          }
        </div>
      }
    </dialog>
  `,
  styles: `
    :host {
      display: block;
      min-height: 100%;
    }
    .cover {
      width: 100%;
      max-width: none;
      height: 100%;
      max-height: none;
      padding: 16px;
      margin: 0;
      color: var(--phx-ink);
      background-color: color-mix(in srgb, var(--phx-surface) 80%, transparent);
      border: 0;
    }
    .cover[open] {
      display: flex;
      align-items: center;
      justify-content: center;
    }
    .cover::backdrop {
      background: transparent;
    }
    .notice {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: center;
      max-width: 440px;
      padding: 28px 24px;
      text-align: center;
      background-color: var(--phx-surface);
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-large);
      box-shadow: var(--phx-shadow);
    }
    .spinner {
      margin-bottom: 8px;
    }
    .title {
      margin: 0;
      font: var(--phx-heading-18);
    }
    .text {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .notice button {
      margin-top: 8px;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0 40px;
    }
    phx-error {
      margin-bottom: 40px;
    }
  `,
  host: {
    '[attr.data-startup]': 'startup.state()',
  },
})
export class KeelShellComponent {
  protected readonly startup = inject(KeelStartup);
  protected readonly restart = inject(KeelRestart);
  protected readonly spinnerSize = SPINNER_SIZE;
  private readonly cover = viewChild<ElementRef<HTMLDialogElement>>('cover');
  protected readonly labels = inject(PHX_LABELS);
  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly theme = inject(PhxThemeService);
  private readonly router = inject(Router);
  private readonly location = inject(Location);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly workspace = inject(KeelWorkspace);
  private readonly toasts = inject(PhxToastService);
  private readonly modals = inject(PhxModalService);
  private readonly panels = [inject(PhxConfirmService), inject(PhxDrawerService)];
  private readonly kept = inject(KeelKeptDialogs);

  protected readonly failedText = computed(() => this.i18n.t(BOOT_FAILED_KEY));
  protected readonly coverTitle = computed(() =>
    this.i18n.t(this.restart.expected() ? RESTART_TITLE_KEY : RESTART_LOST_KEY),
  );
  protected readonly coverText = computed(() =>
    this.i18n.t(this.restart.stalled() ? RESTART_STALLED_KEY : RESTART_TEXT_KEY),
  );

  constructor() {
    inject(KeelEvents).subscribe();
    const personZone = inject(KeelPersonZone);
    effect(() => {
      const principal = this.boot.principal();
      untracked(() => void personZone.keep(principal));
    });
    this.client.unauthenticated.pipe(takeUntilDestroyed()).subscribe(() => this.expire());
    this.boot.suEnded.pipe(takeUntilDestroyed()).subscribe(() => void this.comeBack());
    effect(() => {
      const dialog = this.cover()?.nativeElement;
      const visible = this.restart.visible();
      if (dialog !== undefined) {
        untracked(() => present(dialog, visible));
      }
    });
    this.restart.recovered$.pipe(takeUntilDestroyed()).subscribe(() => void this.reopen());
    effect(() => {
      const brand = this.boot.brand();
      if (brand !== null) {
        untracked(() => applyBrand(this.theme, brand));
      }
    });
  }

  retry(): void {
    this.startup.reset();
    void this.router
      .navigateByUrl(this.location.path() || HOME_URL, { onSameUrlNavigation: 'reload' })
      .catch(() => false);
  }

  protected keepOpen(): void {
    const dialog = this.cover()?.nativeElement;
    if (dialog !== undefined) {
      present(dialog, this.restart.visible());
    }
  }

  private async reopen(): Promise<void> {
    const func = this.screenFunction();
    if (func !== null && !(await this.exists(func))) {
      await this.router.navigateByUrl(HOME_URL).catch(() => false);
      return;
    }
    this.workspace.refresh();
  }

  private async comeBack(): Promise<void> {
    if (this.onAuthRoute()) {
      return;
    }
    this.panels.forEach((panel) => panel.closeAll());
    this.modals.closeAll();
    await this.router.navigateByUrl(HOME_URL).catch(() => false);
    try {
      await this.startup.ready();
    } catch {
      return;
    }
    const text = this.i18n.t(SU_ENDED_KEY);
    if (!this.toasts.toasts().some((toast) => toast.text.includes(text))) {
      this.toasts.danger(text);
    }
  }

  private screenFunction(): string | null {
    const segments = this.router.parseUrl(this.router.url).root.children['primary']?.segments ?? [];
    return segments.length > 1 && segments[0].path === SCREEN_PATH ? segments[1].path : null;
  }

  private async exists(func: string): Promise<boolean> {
    if (this.boot.views().includes(func)) {
      return true;
    }
    try {
      await this.descriptors.get(func);
      return true;
    } catch (error: unknown) {
      return !(error instanceof KeelCallError && error.error.code === NOT_FOUND);
    }
  }

  private expire(): void {
    if (this.onAuthRoute()) {
      return;
    }
    const current = this.navigatingTo() ?? this.router.url;
    this.panels.forEach((panel) => panel.closeAll());
    for (const ref of [...this.modals.modals()].reverse()) {
      if (!this.kept.keeps(ref)) {
        ref.close();
      }
    }
    this.startup.reset();
    void this.router.navigateByUrl(loginUrl(this.router, current));
  }

  private onAuthRoute(): boolean {
    const pending = this.navigatingTo();
    return authRoute(this.router.url) || (pending !== null && authRoute(pending));
  }

  private navigatingTo(): string | null {
    const pending = this.router.getCurrentNavigation();
    return pending === null ? null : this.router.serializeUrl(pending.extractedUrl);
  }
}
