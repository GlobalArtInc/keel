import { DOCUMENT, NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  Injector,
  afterNextRender,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import {
  KeelAuth,
  KeelI18n,
  type LoggedIn,
  type OfferedMethods,
  type PasskeyChallengeParams,
  type SignInMethod,
} from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { KEEL_OPEN_EXTERNAL, KeelMethodIconComponent } from '@globalart/keel/renderer';
import { PhxLoaderComponent } from '@globalart/phoenix-ui';
import { HOME_URL, LOGIN_PATH, RETURN_TO } from '../guard';
import { KEEL_PAGE_ADDRESS, trustedAddress, type PageAddress } from './address';
import { ATTEMPT_LIFETIME_MS, KeelSignInAttempts } from './attempts';
import { placeOf, type SignInPlace } from './place';
import { available, get } from './webauthn';

export const LOGIN_OR_KEY = 'keel.shell.login.or';
export const LOGIN_CONTINUE_KEY = 'keel.shell.login.continue';
export const LOGIN_PASSKEY_KEY = 'keel.shell.login.passkey';

export const LEAVE_PATIENCE_MS = 10_000;

const OPENID = 'oidc';
const PASSKEY = 'passkey';
const MOST_NAMED_SERVICES = 2;
const SERVICES = ['google', 'microsoft', 'apple', 'facebook', 'github', 'gitlab'];

export interface SignInOffer extends SignInPlace {
  openid: SignInMethod[];
  services: SignInMethod[];
  passkey: boolean;
}

export interface SignInWay {
  id: string;
  kind: string;
  label: string;
  square: boolean;
}

export type SignInFailure = CallError | null;

export function offerOf(offered: OfferedMethods, page: PageAddress): SignInOffer | null {
  const place = placeOf(offered.address, page);
  if (place === null) {
    return null;
  }
  const offer: SignInOffer = {
    ...place,
    openid: offered.methods.filter((method) => method.kind === OPENID),
    services: SERVICES.flatMap((kind) => offered.methods.filter((method) => method.kind === kind)),
    passkey: offered.passkey && available(),
  };
  return offer.openid.length > 0 || offer.services.length > 0 || offer.passkey ? offer : null;
}

@Component({
  selector: 'keel-sign-in-ways',
  imports: [NgTemplateOutlet, PhxLoaderComponent, KeelMethodIconComponent],
  template: `
    @if (shown()) {
      <div class="or">{{ orLabel() }}</div>
      <div class="ways">
        @for (way of wide(); track way.id) {
          <ng-container [ngTemplateOutlet]="entry" [ngTemplateOutletContext]="{ $implicit: way }" />
        }
        @if (squares().length > 0) {
          <div class="squares">
            @for (way of squares(); track way.id) {
              <ng-container
                [ngTemplateOutlet]="entry"
                [ngTemplateOutletContext]="{ $implicit: way }"
              />
            }
          </div>
        }
        @for (way of passkeys(); track way.id) {
          <ng-container [ngTemplateOutlet]="entry" [ngTemplateOutletContext]="{ $implicit: way }" />
        }
      </div>
    }
    <ng-template #entry let-way>
      @if (elsewhere(); as href) {
        <a
          class="way"
          [class.square]="way.square"
          [href]="href"
          [attr.data-way]="way.kind"
          [attr.aria-label]="way.square ? way.label : null"
        >
          <ng-container [ngTemplateOutlet]="face" [ngTemplateOutletContext]="{ $implicit: way }" />
        </a>
      } @else {
        <button
          type="button"
          class="way"
          [class.square]="way.square"
          [disabled]="disabled() || busy()"
          [attr.data-way]="way.kind"
          [attr.aria-label]="way.square ? way.label : null"
          [attr.aria-busy]="working() === way.id ? 'true' : null"
          (click)="start(way, $event)"
        >
          <ng-container [ngTemplateOutlet]="face" [ngTemplateOutletContext]="{ $implicit: way }" />
        </button>
      }
    </ng-template>
    <ng-template #face let-way>
      <span class="icon">
        @if (working() === way.id) {
          <phx-loader [size]="20" />
        } @else {
          <keel-method-icon [kind]="way.kind" />
        }
      </span>
      @if (!way.square) {
        <span class="label">{{ way.label }}</span>
      }
    </ng-template>
  `,
  styles: `
    :host {
      display: block;
    }
    .or {
      display: flex;
      gap: 14px;
      align-items: center;
      margin: 21px 0 14px;
      font: 400 14px/20px var(--phx-font-sans);
      color: var(--phx-ink-muted);
    }
    .or::before,
    .or::after {
      flex: 1;
      height: 1px;
      content: '';
      background-color: var(--phx-line);
    }
    .ways {
      display: flex;
      flex-direction: column;
      gap: 10px;
    }
    .squares {
      display: grid;
      grid-auto-columns: minmax(0, 1fr);
      grid-auto-flow: column;
      gap: 10px;
    }
    .way {
      position: relative;
      box-sizing: border-box;
      display: flex;
      align-items: center;
      justify-content: center;
      width: 100%;
      height: 38px;
      padding: 0 44px;
      margin: 0;
      font: 500 15px/20px var(--phx-font-sans);
      color: var(--phx-ink);
      text-decoration: none;
      cursor: pointer;
      background-color: transparent;
      border: 1px solid color-mix(in srgb, var(--phx-line) 74%, var(--phx-line-strong));
      border-radius: var(--phx-radius-medium);
      outline: none;
      transition: background-color var(--phx-transition-fast);
    }
    @media (hover: hover) {
      .way:hover {
        background-color: var(--phx-tonal-hover);
      }
    }
    .way:focus-visible {
      background-color: var(--phx-tonal-hover);
    }
    .way:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .way:disabled {
      cursor: not-allowed;
      background-color: transparent;
    }
    .way:disabled:not([aria-busy]) {
      opacity: 0.5;
    }
    .square {
      padding: 0;
    }
    .icon {
      display: inline-flex;
    }
    .way:not(.square) .icon {
      position: absolute;
      left: 14px;
    }
    .label {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
  `,
  host: {
    '(window:pageshow)': 'resume($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelSignInWaysComponent {
  private readonly auth = inject(KeelAuth);
  private readonly i18n = inject(KeelI18n);
  private readonly attempts = inject(KeelSignInAttempts);
  private readonly page = inject(KEEL_PAGE_ADDRESS);
  private readonly leave = inject(KEEL_OPEN_EXTERNAL);
  private readonly offer = signal<SignInOffer | null>(null);
  private readonly held = signal<string | null>(null);
  private readonly days = signal<number | null>(null);
  private readonly injector = inject(Injector);
  private readonly document = inject(DOCUMENT);
  private readonly closing = new AbortController();
  private patience: ReturnType<typeof setTimeout> | undefined;

  readonly returnTo = input(HOME_URL);
  readonly disabled = input(false);
  readonly remember = input(false);
  readonly started = output();
  readonly failed = output<SignInFailure>();
  readonly answered = output<Envelope<LoggedIn>>();

  readonly shown = computed(() => this.offer() !== null);
  readonly working = this.held.asReadonly();
  readonly busy = computed(() => this.held() !== null);
  readonly rememberDays = this.days.asReadonly();

  protected readonly elsewhere = computed(() => {
    const origin = this.offer()?.elsewhere ?? null;
    if (origin === null) {
      return null;
    }
    const url = new URL(`/${LOGIN_PATH}`, origin);
    if (this.returnTo() !== HOME_URL) {
      url.searchParams.set(RETURN_TO, this.returnTo());
    }
    return url.href;
  });
  protected readonly orLabel = computed(() => this.i18n.t(LOGIN_OR_KEY));
  private readonly named = computed(() => {
    const count = this.offer()?.services.length ?? 0;
    return count > MOST_NAMED_SERVICES ? 1 : count;
  });
  protected readonly wide = computed<SignInWay[]>(() => {
    const offer = this.offer();
    return offer === null
      ? []
      : [...offer.openid, ...offer.services.slice(0, this.named())].map((method) =>
          this.wayOf(method, false),
        );
  });
  protected readonly squares = computed<SignInWay[]>(() =>
    (this.offer()?.services.slice(this.named()) ?? []).map((method) => this.wayOf(method, true)),
  );
  protected readonly passkeys = computed<SignInWay[]>(() =>
    this.offer()?.passkey
      ? [{ id: PASSKEY, kind: PASSKEY, label: this.i18n.t(LOGIN_PASSKEY_KEY), square: false }]
      : [],
  );

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      clearTimeout(this.patience);
      this.closing.abort();
    });
    void this.load();
  }

  async start(way: SignInWay, event: Event): Promise<void> {
    if (this.disabled() || this.busy()) {
      return;
    }
    const button = event.currentTarget;
    this.held.set(way.id);
    this.started.emit();
    let leaving = false;
    try {
      leaving = way.kind === PASSKEY ? await this.prove() : await this.depart(way.id);
    } catch {
      this.fail(null);
    }
    if (this.gone) {
      return;
    }
    if (leaving) {
      this.patience = setTimeout(() => this.release(), LEAVE_PATIENCE_MS);
      return;
    }
    this.release();
    this.refocus(button);
  }

  protected resume(event: PageTransitionEvent): void {
    if (event.persisted) {
      this.release();
    }
  }

  private get gone(): boolean {
    return this.closing.signal.aborted;
  }

  private release(): void {
    clearTimeout(this.patience);
    this.held.set(null);
  }

  private refocus(button: EventTarget | null): void {
    afterNextRender(
      () => {
        const focused = this.document.activeElement;
        if (button instanceof HTMLElement && (focused === null || focused === this.document.body)) {
          button.focus();
        }
      },
      { injector: this.injector },
    );
  }

  private async load(): Promise<void> {
    try {
      const envelope = await this.auth.offered();
      this.days.set(envelope.ok ? (envelope.data.rememberDays ?? 0) : 0);
      this.offer.set(envelope.ok ? offerOf(envelope.data, this.page) : null);
    } catch {
      this.days.set(0);
      this.offer.set(null);
    }
  }

  private async depart(method: string): Promise<boolean> {
    const envelope = await this.auth.startProvider({ method, ...this.kept() });
    if (this.gone) {
      return false;
    }
    if (!envelope.ok) {
      this.fail(envelope.error);
      return false;
    }
    const { url, state, binder } = envelope.data;
    const target = trustedAddress(url, this.page);
    const saved =
      target !== null &&
      this.attempts.save(state, {
        binder,
        purpose: 'sign-in',
        method,
        returnTo: this.returnTo(),
        until: Date.now() + ATTEMPT_LIFETIME_MS,
      });
    if (!saved) {
      this.fail(null);
      return false;
    }
    this.leave(target.href);
    return true;
  }

  private async prove(): Promise<boolean> {
    const envelope = await this.auth.passkeyChallenge(this.kept());
    if (!envelope.ok) {
      this.fail(envelope.error);
      return false;
    }
    if (this.gone) {
      return false;
    }
    const proof = await get(envelope.data, this.closing.signal);
    if (proof === null || this.gone) {
      return false;
    }
    const answer = await this.auth.verifyPasskey(proof);
    if (!this.gone) {
      this.answered.emit(answer);
    }
    return false;
  }

  private kept(): PasskeyChallengeParams {
    return this.remember() ? { remember: true } : {};
  }

  private fail(failure: SignInFailure): void {
    if (!this.gone) {
      this.failed.emit(failure);
    }
  }

  private wayOf(method: SignInMethod, square: boolean): SignInWay {
    return {
      id: method.id,
      kind: method.kind,
      label: this.i18n.t(LOGIN_CONTINUE_KEY, { name: method.name }),
      square,
    };
  }
}
