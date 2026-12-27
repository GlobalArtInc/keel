import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { ActivatedRoute, Router, RouterLink, type UrlTree } from '@angular/router';
import {
  KeelAuth,
  KeelBoot,
  KeelI18n,
  type FinishProviderParams,
  type IdentityConfirmed,
  type LoggedIn,
} from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxFullscreenLayoutComponent,
  PhxLogonComponent,
  PhxTextButtonComponent,
} from '@globalart/phoenix-ui';
import { CALLBACK_METHOD, loginUrl, returnTarget, screenUrl } from '../guard';
import { KeelBrandComponent } from '../layout/brand.component';
import { SECURITY_TITLE_KEY, TOTP_ENROLL } from '../security/totp';
import { KeelSignInAttempts, type SignInAttempt } from './attempts';
import { LOGIN_FAILED_KEY, logonBrand } from './login.component';
import { refusal } from './refusal';
import { KeelSignInState, type ProviderArrival } from './sign-in-state';

export const CALLBACK_TITLE_KEY = 'keel.shell.callback.title';
export const CALLBACK_PENDING_KEY = 'keel.shell.callback.pending';
export const CALLBACK_BACK_KEY = 'keel.shell.callback.back';
export const CALLBACK_CANCELLED_KEY = 'keel.shell.callback.cancelled';
export const CALLBACK_LOST_KEY = 'keel.shell.callback.lost';
export const AUTH_BUSY_KEY = 'auth.error.busy';
export const BUSY_REPEATS = 3;
export const BUSY_DELAY_MS = 1000;

const CANCELLED = ['access_denied', 'user_cancelled_authorize'];

export type CallbackState = { phase: 'pending' } | { phase: 'failed'; message: string };

export type CallbackOrigin = Pick<SignInAttempt, 'purpose' | 'returnTo'>;

export interface CallbackExit {
  label: string;
  target: UrlTree;
}

type Send<T> = (params: FinishProviderParams) => Promise<Envelope<T>>;

function pause(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, BUSY_DELAY_MS));
}

function isBusy(envelope: Envelope<unknown>): boolean {
  return !envelope.ok && envelope.error.key === AUTH_BUSY_KEY;
}

@Component({
  selector: 'keel-callback',
  imports: [
    RouterLink,
    PhxFullscreenLayoutComponent,
    PhxLogonComponent,
    PhxBannerComponent,
    PhxTextButtonComponent,
    KeelBrandComponent,
  ],
  template: `
    <phx-fullscreen-layout [loading]="failure() === null">
      <keel-brand phxLogo size="page" [brand]="brand()" />
      <phx-logon [title]="title()">
        @if (failure(); as message) {
          <phx-banner status="danger" role="alert">{{ message }}</phx-banner>
        } @else {
          <p class="pending" role="status">{{ pendingText() }}</p>
        }
        @if (failure() !== null) {
          <a phxLogonFooter phxTextButton="link" class="back" [routerLink]="exit().target">
            {{ exit().label }}
          </a>
        }
      </phx-logon>
    </phx-fullscreen-layout>
  `,
  styles: `
    :host {
      display: block;
    }
    .pending {
      margin: 0;
      color: var(--phx-ink-muted);
      text-align: center;
    }
  `,
  host: {
    '[attr.data-phase]': 'state().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelCallbackComponent {
  private readonly auth = inject(KeelAuth);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly attempts = inject(KeelSignInAttempts);
  private readonly signIn = inject(KeelSignInState);
  private readonly method = inject(ActivatedRoute).snapshot.paramMap.get(CALLBACK_METHOD);
  private readonly held = signal<CallbackState>({ phase: 'pending' });
  private readonly attempt = signal<CallbackOrigin | null>(null);
  private proof: FinishProviderParams | null = null;
  private gone = false;

  readonly state = this.held.asReadonly();

  protected readonly brand = computed(() => logonBrand(this.boot, this.i18n));
  protected readonly title = computed(() => this.i18n.t(CALLBACK_TITLE_KEY));
  protected readonly pendingText = computed(() => this.i18n.t(CALLBACK_PENDING_KEY));
  protected readonly failure = computed(() => {
    const state = this.held();
    return state.phase === 'failed' ? state.message : null;
  });
  protected readonly exit = computed<CallbackExit>(() => {
    const attempt = this.attempt();
    return attempt?.purpose === 'link'
      ? { label: this.i18n.t(SECURITY_TITLE_KEY), target: screenUrl(this.router, TOTP_ENROLL) }
      : {
          label: this.i18n.t(CALLBACK_BACK_KEY),
          target: loginUrl(this.router, attempt?.returnTo ?? null),
        };
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.proof = null;
    });
    const attempt = this.receive(this.signIn.takeArrival());
    if (attempt !== null) {
      void this.complete(attempt);
    }
  }

  private receive(arrival: ProviderArrival | null): SignInAttempt | null {
    if (arrival === null || arrival.state === null) {
      return this.stop(CALLBACK_LOST_KEY);
    }
    const taken = this.attempts.take(arrival.state);
    if (taken.found === 'no-storage') {
      return this.stop(LOGIN_FAILED_KEY);
    }
    if (taken.found === 'nothing' || taken.attempt.method !== this.method) {
      return this.stop(CALLBACK_LOST_KEY);
    }
    const { attempt } = taken;
    this.attempt.set({ purpose: attempt.purpose, returnTo: attempt.returnTo });
    if (arrival.error !== null) {
      return this.stop(
        CANCELLED.includes(arrival.error) ? CALLBACK_CANCELLED_KEY : LOGIN_FAILED_KEY,
      );
    }
    if (arrival.code === null) {
      return this.stop(LOGIN_FAILED_KEY);
    }
    this.proof = {
      method: attempt.method,
      state: arrival.state,
      binder: attempt.binder,
      code: arrival.code,
      ...(arrival.iss === null ? {} : { iss: arrival.iss }),
    };
    return attempt;
  }

  private async complete(attempt: SignInAttempt): Promise<void> {
    try {
      if (attempt.purpose === 'link') {
        await this.link();
      } else {
        await this.enter(returnTarget(attempt.returnTo));
      }
    } catch {
      this.stop(LOGIN_FAILED_KEY);
    }
  }

  private async enter(target: string): Promise<void> {
    const data = await this.deliver<LoggedIn>((params) => this.auth.finishProvider(params));
    if (data === null) {
      return;
    }
    if (data.state === 'totp') {
      this.signIn.leaveChallenge(data.challenge);
      await this.router.navigateByUrl(loginUrl(this.router, target), { replaceUrl: true });
      return;
    }
    await this.router.navigateByUrl(target, { replaceUrl: true });
  }

  private async link(): Promise<void> {
    const data = await this.deliver<IdentityConfirmed>((params) =>
      this.auth.confirmIdentity(params),
    );
    if (data === null) {
      return;
    }
    this.signIn.leaveLinked({ name: data.name, label: data.label ?? null });
    await this.router.navigateByUrl(screenUrl(this.router, TOTP_ENROLL), { replaceUrl: true });
  }

  private async deliver<T>(send: Send<T>): Promise<T | null> {
    try {
      for (let repeat = 0; this.proof !== null; repeat += 1) {
        const envelope = await send(this.proof);
        if (this.gone) {
          return null;
        }
        if (envelope.ok) {
          return envelope.data;
        }
        if (!isBusy(envelope) || repeat === BUSY_REPEATS) {
          this.refuse(envelope.error);
          return null;
        }
        await pause();
      }
      return null;
    } finally {
      this.proof = null;
    }
  }

  private refuse(error: CallError): void {
    this.held.set({ phase: 'failed', message: refusal(this.i18n, error) });
  }

  private stop(key: string): null {
    this.held.set({ phase: 'failed', message: this.i18n.t(key) });
    return null;
  }
}
