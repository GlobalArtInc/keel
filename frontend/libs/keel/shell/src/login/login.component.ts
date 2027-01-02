import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  afterRenderEffect,
  computed,
  inject,
  linkedSignal,
  signal,
  viewChild,
  type WritableSignal,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormControl, FormGroup, ReactiveFormsModule, Validators } from '@angular/forms';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  KeelAuth,
  KeelBoot,
  KeelI18n,
  UNAUTHENTICATED_KEY,
  type LoggedIn,
  type RedeemKeyParams,
  type Redeemed,
} from '@globalart/keel/client';
import type { BootPrincipal, CallError, Envelope, Id } from '@globalart/keel/meta';
import { BACK_KEY } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxFullscreenLayoutComponent,
  PhxInputComponent,
  PhxLogonComponent,
  PhxPasswordComponent,
  PhxTextButtonComponent,
} from '@globalart/phoenix-ui';
import { HOME_URL, KeelStartup, RESET_PATH, RETURN_TO, returnTarget } from '../guard';
import { KeelBrandComponent } from '../layout/brand.component';
import { brandOf, type BrandView } from '../layout/sidebar';
import { BOOT_FAILED_KEY, RESTART_LOST_KEY } from '../shell';
import { KeelSignInAttempts } from './attempts';
import { refusal } from './refusal';
import { KeelSignInState } from './sign-in-state';
import { KeelSignInWaysComponent, type SignInFailure } from './ways.component';

export const KEY_PARAM = 'key';
export const BRAND_KEY = 'keel.brand';
export const LOGIN_TITLE_KEY = 'keel.shell.login.title';
export const LOGIN_LOGIN_KEY = 'keel.shell.login.login';
export const LOGIN_PASSWORD_KEY = 'keel.shell.login.password';
export const LOGIN_REMEMBER_KEY = 'keel.shell.login.remember';
export const LOGIN_REMEMBER_HINT_KEY = 'keel.shell.login.remember_hint';
export const LOGIN_SUBMIT_KEY = 'keel.shell.login.submit';
export const LOGIN_CODE_KEY = 'keel.shell.login.code';
export const LOGIN_CODE_HINT_KEY = 'keel.shell.login.code_hint';
export const LOGIN_VERIFY_KEY = 'keel.shell.login.verify';
export const LOGIN_KEY_KEY = 'keel.shell.login.key';
export const LOGIN_KEY_FAILED_KEY = 'keel.shell.login.key_failed';
export const LOGIN_FAILED_KEY = 'keel.shell.login.failed';
export const LOGIN_FORGOT_KEY = 'keel.shell.login.forgot';
export const LOGIN_SWITCH_TITLE_KEY = 'keel.shell.login.switch_title';
export const LOGIN_SWITCH_TEXT_KEY = 'keel.shell.login.switch_text';
export const LOGIN_SWITCH_STAY_KEY = 'keel.shell.login.switch_stay';
export const LOGIN_LINK_DEAD_KEY = 'keel.shell.login.link_dead';
export const LOGIN_SIGNED_IN_AS_KEY = 'keel.shell.login.signed_in_as';
export const LOGIN_GO_ON_KEY = 'keel.shell.login.go_on';
export const AUTH_KEY_KEY = 'auth.error.key';
export const AUTH_KEY_OTHER_KEY = 'auth.error.key_other';

export interface KeySwitch {
  kind: 'switch';
  login: string;
  current: string;
  holder: Id;
}

export interface KeyRefused {
  kind: 'refused';
  title: string;
  message: string;
}

export type LoginStep =
  { kind: 'password' } | { kind: 'code'; challenge: string } | KeySwitch | KeyRefused;

export interface LoginNotice {
  title: string | null;
  message: string;
}

const PASSWORD_STEP: LoginStep = { kind: 'password' };

let sequence = 0;

export function logonBrand(boot: KeelBoot, i18n: KeelI18n): BrandView {
  return brandOf(boot.brand() ?? { name: BRAND_KEY, hue: 0, chroma: 0 }, (key) => i18n.t(key));
}

function sessionHolder(principal: BootPrincipal | null): string | null {
  const actor = principal?.actor;
  return (actor?.via === 'su' ? actor.login : principal?.login) ?? null;
}

function switchOf(error: CallError): KeySwitch | null {
  const params: Record<string, unknown> = error.params ?? {};
  const { login, current, holder } = params;
  return error.key === AUTH_KEY_OTHER_KEY &&
    typeof login === 'string' &&
    typeof current === 'string' &&
    typeof holder === 'string'
    ? { kind: 'switch', login, current, holder }
    : null;
}

function required(): FormControl<string> {
  return new FormControl('', { nonNullable: true, validators: [Validators.required] });
}

@Component({
  selector: 'keel-login',
  imports: [
    ReactiveFormsModule,
    RouterLink,
    PhxFullscreenLayoutComponent,
    PhxLogonComponent,
    PhxInputComponent,
    PhxPasswordComponent,
    PhxCheckboxComponent,
    PhxButtonComponent,
    PhxTextButtonComponent,
    PhxBannerComponent,
    KeelBrandComponent,
    KeelSignInWaysComponent,
  ],
  template: `
    <phx-fullscreen-layout [loading]="redeeming()">
      <keel-brand phxLogo size="page" [brand]="brand()" />
      <phx-logon [title]="title()">
        @if (redeeming()) {
          <p class="redeeming" role="status">{{ redeemingText() }}</p>
        } @else if (step().kind === 'switch') {
          <div
            #panel
            class="asked"
            role="group"
            tabindex="-1"
            [attr.aria-label]="title()"
            [attr.aria-describedby]="aboutId"
          >
            @if (notice(); as notice) {
              <phx-banner status="danger" role="alert" [title]="notice.title">
                {{ notice.message }}
              </phx-banner>
            }
            <p class="about" [id]="aboutId">{{ aboutText() }}</p>
            <div class="choice">
              <button
                phxButton="primary"
                type="button"
                class="submit"
                data-action="switch"
                [loading]="busy()"
                (click)="replaceSession($event)"
              >
                {{ submitLabel() }}
              </button>
              <button
                phxButton
                type="button"
                class="submit"
                data-action="stay"
                [disabled]="busy()"
                (click)="leave()"
              >
                {{ stayLabel() }}
              </button>
            </div>
          </div>
        } @else if (step().kind === 'refused') {
          <div
            #panel
            class="asked"
            role="group"
            tabindex="-1"
            [attr.aria-label]="title()"
            [attr.aria-describedby]="aboutId"
          >
            <p class="about" role="status" [id]="aboutId">{{ aboutText() }}</p>
            <div class="choice">
              <button
                phxButton="primary"
                type="button"
                class="submit"
                data-action="go-on"
                (click)="leave()"
              >
                {{ goOnLabel() }}
              </button>
            </div>
          </div>
        } @else if (step().kind === 'code') {
          <form
            class="form"
            data-step="code"
            novalidate
            [formGroup]="codeForm"
            (ngSubmit)="verify()"
          >
            @if (notice(); as notice) {
              <phx-banner status="danger" role="alert" [title]="notice.title">
                {{ notice.message }}
              </phx-banner>
            }
            <phx-input
              formControlName="code"
              width="full"
              autocomplete="one-time-code"
              [label]="codeLabel()"
            >
              <span phxFooter class="hint">{{ codeHint() }}</span>
            </phx-input>
            <button
              phxButton="primary"
              type="submit"
              class="submit"
              [loading]="busy()"
              [disabled]="busy()"
            >
              {{ verifyLabel() }}
            </button>
          </form>
        } @else {
          <div class="entry">
            <form
              class="form"
              data-step="password"
              novalidate
              [formGroup]="passwordForm"
              (ngSubmit)="login()"
            >
              @if (notice(); as notice) {
                <phx-banner status="danger" role="alert" [title]="notice.title">
                  {{ notice.message }}
                </phx-banner>
              }
              <phx-input
                formControlName="login"
                width="full"
                autocomplete="username"
                [label]="loginLabel()"
              />
              <phx-password
                formControlName="password"
                width="full"
                autocomplete="current-password"
                [label]="passwordLabel()"
              />
              @if (rememberDays() > 0) {
                <phx-checkbox
                  formControlName="remember"
                  [label]="rememberLabel()"
                  [description]="rememberHint()"
                />
              }
              <button
                phxButton="primary"
                type="submit"
                class="submit"
                [loading]="busy()"
                [disabled]="busy() || waiting()"
              >
                {{ submitLabel() }}
              </button>
            </form>
            @if (offering()) {
              <a phxTextButton="link" class="forgot above" [routerLink]="resetPath">
                {{ forgotLabel() }}
              </a>
            }
            <keel-sign-in-ways
              [returnTo]="returnTo()"
              [disabled]="busy()"
              [remember]="remember()"
              (started)="clear()"
              (failed)="fail($event)"
              (answered)="accept($event)"
            />
          </div>
        }
        @if (step().kind === 'code') {
          <button
            phxLogonFooter
            phxTextButton="link"
            type="button"
            class="back"
            (click)="restart()"
          >
            {{ backLabel() }}
          </button>
        } @else if (step().kind === 'password' && !redeeming() && !offering()) {
          <a phxLogonFooter phxTextButton="link" class="forgot" [routerLink]="resetPath">
            {{ forgotLabel() }}
          </a>
        }
      </phx-logon>
    </phx-fullscreen-layout>
  `,
  styles: `
    :host {
      display: block;
    }
    phx-logon {
      overflow-wrap: anywhere;
    }
    .form {
      --phx-control-height: 38px;

      display: flex;
      flex-direction: column;
      gap: 20px;
    }
    .entry {
      display: flex;
      flex-direction: column;
    }
    .above {
      align-self: center;
      margin-top: 15px;
    }
    .submit {
      --phx-button-width: 100%;

      font: 500 15px/20px var(--phx-font-sans);
    }
    .redeeming {
      margin: 0;
      color: var(--phx-ink-muted);
      text-align: center;
    }
    .asked {
      display: flex;
      flex-direction: column;
      gap: 20px;
      outline: none;
    }
    .about {
      margin: 0;
      color: var(--phx-ink-muted);
      text-align: center;
      text-wrap: balance;
    }
    .choice {
      --phx-control-height: 38px;

      display: flex;
      flex-direction: column;
      gap: 10px;
    }
    .hint {
      font: var(--phx-text-12);
      color: var(--phx-ink-muted);
    }
  `,
  host: {
    '[attr.data-step]': 'redeeming() ? "key" : step().kind',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelLoginComponent {
  private readonly auth = inject(KeelAuth);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly startup = inject(KeelStartup);
  private readonly attempts = inject(KeelSignInAttempts);
  private readonly challenge = inject(KeelSignInState).takeChallenge();
  private readonly held = signal<LoginStep>(
    this.challenge === null ? PASSWORD_STEP : { kind: 'code', challenge: this.challenge },
  );
  private readonly key = this.route.snapshot.queryParamMap.get(KEY_PARAM) ?? '';
  private signedIn = sessionHolder(this.boot.principal());
  private unanswered = false;
  private readonly ways = viewChild(KeelSignInWaysComponent);
  private readonly panel = viewChild<ElementRef<HTMLElement>>('panel');
  private readonly working = signal(false);
  private readonly redeem = signal(false);
  private readonly shown = signal<LoginNotice | null>(null);

  readonly passwordForm = new FormGroup({
    login: required(),
    password: required(),
    remember: new FormControl(false, { nonNullable: true }),
  });
  private readonly ticked = toSignal(this.passwordForm.controls.remember.valueChanges, {
    initialValue: false,
  });
  readonly codeForm = new FormGroup({ code: required() });
  readonly resetPath = `/${RESET_PATH}`;
  readonly aboutId = `keel-login-about-${++sequence}`;

  readonly step = this.held.asReadonly();
  readonly busy = this.working.asReadonly();
  readonly redeeming = this.redeem.asReadonly();
  readonly notice = this.shown.asReadonly();
  readonly offering = computed(() => this.ways()?.shown() ?? false);
  readonly waiting = computed(() => this.ways()?.busy() ?? false);
  private readonly days = linkedSignal<number | null, number>({
    source: () => this.ways()?.rememberDays() ?? null,
    computation: (answered, known) => answered ?? known?.value ?? 0,
  });
  readonly rememberDays = this.days.asReadonly();
  readonly remember = computed(() => this.ticked() && this.rememberDays() > 0);

  protected readonly brand = computed(() => logonBrand(this.boot, this.i18n));
  protected readonly title = computed(() => {
    const step = this.step();
    switch (step.kind) {
      case 'switch':
        return this.i18n.t(LOGIN_SWITCH_TITLE_KEY, { login: step.login });
      case 'refused':
        return step.title;
      default:
        return this.i18n.t(LOGIN_TITLE_KEY);
    }
  });
  protected readonly aboutText = computed(() => {
    const step = this.step();
    switch (step.kind) {
      case 'switch':
        return this.i18n.t(LOGIN_SWITCH_TEXT_KEY, { current: step.current });
      case 'refused':
        return step.message;
      default:
        return '';
    }
  });
  protected readonly loginLabel = computed(() => this.i18n.t(LOGIN_LOGIN_KEY));
  protected readonly passwordLabel = computed(() => this.i18n.t(LOGIN_PASSWORD_KEY));
  protected readonly rememberLabel = computed(() => this.i18n.t(LOGIN_REMEMBER_KEY));
  protected readonly rememberHint = computed(() =>
    this.i18n.t(LOGIN_REMEMBER_HINT_KEY, { days: this.rememberDays() }),
  );
  protected readonly submitLabel = computed(() => this.i18n.t(LOGIN_SUBMIT_KEY));
  protected readonly codeLabel = computed(() => this.i18n.t(LOGIN_CODE_KEY));
  protected readonly codeHint = computed(() => this.i18n.t(LOGIN_CODE_HINT_KEY));
  protected readonly verifyLabel = computed(() => this.i18n.t(LOGIN_VERIFY_KEY));
  protected readonly redeemingText = computed(() => this.i18n.t(LOGIN_KEY_KEY));
  protected readonly backLabel = computed(() => this.i18n.t(BACK_KEY));
  protected readonly forgotLabel = computed(() => this.i18n.t(LOGIN_FORGOT_KEY));
  protected readonly stayLabel = computed(() => this.i18n.t(LOGIN_SWITCH_STAY_KEY));
  protected readonly goOnLabel = computed(() => this.i18n.t(LOGIN_GO_ON_KEY));

  constructor() {
    this.attempts.sweep();
    afterRenderEffect(() => {
      const panel = this.panel()?.nativeElement;
      if (this.step().kind === 'switch' || this.step().kind === 'refused') {
        panel?.focus();
      }
    });
    if (this.key !== '') {
      void this.redeemKey({ key: this.key }, this.redeem);
    }
  }

  returnTo(): string {
    return returnTarget(this.route.snapshot.queryParamMap.get(RETURN_TO));
  }

  async login(): Promise<void> {
    this.passwordForm.markAllAsTouched();
    if (this.busy() || this.waiting() || this.passwordForm.invalid) {
      return;
    }
    const { login, password } = this.passwordForm.getRawValue();
    const kept = this.remember() ? { remember: true } : {};
    await this.perform(this.auth.login({ login, password, ...kept }));
  }

  async verify(): Promise<void> {
    const step = this.step();
    this.codeForm.markAllAsTouched();
    if (this.busy() || this.codeForm.invalid || step.kind !== 'code') {
      return;
    }
    const { code } = this.codeForm.getRawValue();
    await this.perform(this.auth.verifyTotp({ challenge: step.challenge, code }));
  }

  protected clear(): void {
    this.shown.set(null);
  }

  protected fail(failure: SignInFailure): void {
    if (failure === null) {
      this.shown.set({ title: null, message: this.i18n.t(LOGIN_FAILED_KEY) });
    } else {
      this.refuse(failure);
    }
  }

  protected async accept(answer: Envelope<LoggedIn>): Promise<void> {
    await this.perform(Promise.resolve(answer));
  }

  restart(): void {
    this.held.set(PASSWORD_STEP);
    this.shown.set(null);
    this.codeForm.reset();
    this.passwordForm.controls.password.reset();
  }

  protected async replaceSession(event: MouseEvent): Promise<void> {
    const step = this.step();
    if (event.detail > 1 || this.busy() || step.kind !== 'switch') {
      return;
    }
    await this.redeemKey({ key: this.key, replace: step.holder }, this.working);
  }

  protected async leave(): Promise<void> {
    if (this.busy()) {
      return;
    }
    if (this.unanswered) {
      this.startup.reset();
    }
    await this.router.navigateByUrl(HOME_URL, { replaceUrl: true });
  }

  private async perform(call: Promise<Envelope<LoggedIn>>): Promise<void> {
    this.working.set(true);
    this.shown.set(null);
    try {
      const envelope = await call;
      if (!envelope.ok) {
        this.refuse(envelope.error);
      } else if (envelope.data.state === 'totp') {
        this.held.set({ kind: 'code', challenge: envelope.data.challenge });
      } else {
        await this.router.navigateByUrl(this.returnTo());
      }
    } catch {
      this.shown.set({ title: null, message: this.i18n.t(LOGIN_FAILED_KEY) });
    } finally {
      this.working.set(false);
    }
  }

  private async redeemKey(
    params: RedeemKeyParams,
    pending: WritableSignal<boolean>,
  ): Promise<void> {
    pending.set(true);
    this.shown.set(null);
    try {
      const envelope = await this.sendKey(params);
      if (envelope.ok) {
        await this.router.navigateByUrl(envelope.data.redirect);
        return;
      }
      const other = switchOf(envelope.error);
      if (other !== null) {
        this.ask(other);
        return;
      }
      this.refuseKey(envelope.error);
    } catch {
      if (this.keepsKey()) {
        return;
      }
    } finally {
      pending.set(false);
    }
    await this.router.navigate([], {
      relativeTo: this.route,
      queryParams: { [KEY_PARAM]: null },
      queryParamsHandling: 'merge',
      replaceUrl: true,
    });
  }

  private async sendKey(params: RedeemKeyParams): Promise<Envelope<Redeemed>> {
    const envelope = await this.auth.redeemKey(params);
    if (envelope.ok || envelope.error.key !== UNAUTHENTICATED_KEY) {
      return envelope;
    }
    this.signedIn = null;
    return params.replace === undefined ? envelope : this.auth.redeemKey(params);
  }

  private keepsKey(): boolean {
    const step = this.step();
    const lost = this.i18n.t(RESTART_LOST_KEY);
    this.unanswered = true;
    if (step.kind === 'switch') {
      this.held.set({ ...step });
      this.shown.set({ title: null, message: lost });
      return true;
    }
    if (this.signedIn !== null) {
      this.held.set({ kind: 'refused', title: lost, message: this.i18n.t(BOOT_FAILED_KEY) });
      return true;
    }
    this.shown.set({ title: null, message: lost });
    return false;
  }

  private ask(other: KeySwitch): void {
    this.signedIn = other.current;
    this.unanswered = false;
    this.held.set(other);
  }

  private refuseKey(error: CallError): void {
    const login = this.signedIn;
    if (login === null) {
      this.held.set(PASSWORD_STEP);
      this.refuse(error, LOGIN_KEY_FAILED_KEY);
      return;
    }
    this.held.set(
      error.key === AUTH_KEY_KEY
        ? {
            kind: 'refused',
            title: this.i18n.t(LOGIN_LINK_DEAD_KEY),
            message: this.unanswered
              ? refusal(this.i18n, error)
              : this.i18n.t(LOGIN_SIGNED_IN_AS_KEY, { login }),
          }
        : {
            kind: 'refused',
            title: this.i18n.t(LOGIN_KEY_FAILED_KEY),
            message: refusal(this.i18n, error),
          },
    );
  }

  private refuse(error: CallError, titleKey?: string): void {
    this.shown.set({
      title: titleKey === undefined ? null : this.i18n.t(titleKey),
      message: refusal(this.i18n, error),
    });
  }
}
