import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  linkedSignal,
  signal,
  viewChild,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormControl, FormGroup, ReactiveFormsModule, Validators } from '@angular/forms';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { KeelAuth, KeelBoot, KeelI18n, type LoggedIn } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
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
import { RESET_PATH, RETURN_TO, returnTarget } from '../guard';
import { KeelBrandComponent } from '../layout/brand.component';
import { brandOf, type BrandView } from '../layout/sidebar';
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

export type LoginStep = { kind: 'password' } | { kind: 'code'; challenge: string };

export interface LoginNotice {
  title: string | null;
  message: string;
}

const PASSWORD_STEP: LoginStep = { kind: 'password' };

export function logonBrand(boot: KeelBoot, i18n: KeelI18n): BrandView {
  return brandOf(boot.brand() ?? { name: BRAND_KEY, hue: 0, chroma: 0 }, (key) => i18n.t(key));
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
        } @else if (!redeeming() && !offering()) {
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
  private readonly attempts = inject(KeelSignInAttempts);
  private readonly challenge = inject(KeelSignInState).takeChallenge();
  private readonly held = signal<LoginStep>(
    this.challenge === null ? PASSWORD_STEP : { kind: 'code', challenge: this.challenge },
  );
  private readonly ways = viewChild(KeelSignInWaysComponent);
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
  protected readonly title = computed(() => this.i18n.t(LOGIN_TITLE_KEY));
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

  constructor() {
    this.attempts.sweep();
    const key = this.route.snapshot.queryParamMap.get(KEY_PARAM);
    if (key !== null && key !== '') {
      void this.redeemKey(key);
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

  private async redeemKey(key: string): Promise<void> {
    this.redeem.set(true);
    try {
      const envelope = await this.auth.redeemKey({ key });
      if (envelope.ok) {
        await this.router.navigateByUrl(envelope.data.redirect);
        return;
      }
      this.refuse(envelope.error, LOGIN_KEY_FAILED_KEY);
    } catch {
      this.shown.set({ title: null, message: this.i18n.t(LOGIN_KEY_FAILED_KEY) });
    } finally {
      this.redeem.set(false);
    }
    await this.router.navigate([], {
      relativeTo: this.route,
      queryParams: { [KEY_PARAM]: null },
      queryParamsHandling: 'merge',
      replaceUrl: true,
    });
  }

  private refuse(error: CallError, titleKey?: string): void {
    this.shown.set({
      title: titleKey === undefined ? null : this.i18n.t(titleKey),
      message: refusal(this.i18n, error),
    });
  }
}
