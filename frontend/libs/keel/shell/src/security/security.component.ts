import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  computed,
  inject,
  signal,
} from '@angular/core';
import { Router } from '@angular/router';
import {
  KeelAuth,
  KeelBoot,
  KeelDates,
  KeelI18n,
  type IdentityOverview,
  type OwnMethod,
} from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import {
  CONFIRM_ONE_KEY,
  KEEL_OPEN_EXTERNAL,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxConfirmService,
  PhxErrorComponent,
  PhxIconButtonComponent,
  PhxLoaderComponent,
  PhxModalRef,
  PhxModalService,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { screenUrl } from '../guard';
import { KEEL_PAGE_ADDRESS, trustedAddress } from '../login/address';
import { ATTEMPT_LIFETIME_MS, KeelSignInAttempts } from '../login/attempts';
import { placeOf } from '../login/place';
import { RESET_FAILED_KEY } from '../login/reset.component';
import { KeelSignInState } from '../login/sign-in-state';
import { LEAVE_PATIENCE_MS } from '../login/ways.component';
import { available, create } from '../login/webauthn';
import { KeelSecurityAddressComponent } from './address.component';
import {
  KeelOwnerConfirmComponent,
  refusedWith,
  type ConfirmAnswer,
  type ConfirmOutcome,
  type ConfirmRequest,
  type ConfirmStep,
} from './confirm.component';
import { KeelTotpDisableComponent } from './disable.component';
import { KeelTotpEnrollComponent } from './enroll.component';
import { KeelPasswordChangeComponent } from './password.component';
import { KeelSecurityRowComponent } from './row.component';
import {
  DISABLE_TITLE_KEY,
  ENROLL_TITLE_KEY,
  PASSWORD_TITLE_KEY,
  SECURITY_DISABLE_KEY,
  SECURITY_ENROLLED_EXCEPT_KEY,
  SECURITY_ENROLLED_KEY,
  SECURITY_ENROLL_KEY,
  SECURITY_NOT_ENROLLED_KEY,
  SECURITY_PASSWORD_KEY,
  SECURITY_TITLE_KEY,
  SECURITY_TOTP_APP_KEY,
  SECURITY_TOTP_KEY,
  TOTP_ENROLL,
  type Enrolled,
} from './totp';
import {
  OWN_SESSION_KEY,
  PASSKEY_EXISTS_KEY,
  PASSKEY_UNSUPPORTED_KEY,
  SECURITY_ADD_ANOTHER_KEY,
  SECURITY_ADD_KEY,
  SECURITY_CHANGE_KEY,
  SECURITY_LINK_DONE_AS_KEY,
  SECURITY_LINK_DONE_KEY,
  SECURITY_LINK_KEY,
  SECURITY_PASSKEYS_KEY,
  SECURITY_REMOVE_KEY,
  SECURITY_REVOKE_NOTE_KEY,
  SECURITY_UNLINK_KEY,
  SECURITY_WAYS_KEY,
  answered,
  changeable,
  deviceName,
  passkeyLines,
  passwordNote,
  serviceLines,
  trustedNames,
  type OverviewState,
  type PasskeyLine,
} from './ways';

export const MODAL_WIDTH = 400;
export const PASSWORD_MODAL_WIDTH = 560;

const PASSKEY_KIND = 'passkey';

@Component({
  selector: 'keel-security',
  imports: [
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxLoaderComponent,
    PhxErrorComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxIconButtonComponent,
    KeelSecurityAddressComponent,
    KeelSecurityRowComponent,
  ],
  template: `
    <phx-page-header compact [title]="title()" />
    <phx-panel class="rows" padding="compact" data-section="ways" [title]="waysLabel()">
      @switch (ways().phase) {
        @case ('loading') {
          <div class="loading"><phx-loader [size]="24" /></div>
        }
        @case ('failed') {
          <phx-error [text]="message()" [retryLabel]="retryLabel()" (retry)="load()" />
        }
        @case ('ready') {
          @if (foreign()) {
            <phx-banner class="foreign" status="info">{{ foreignText() }}</phx-banner>
          }
          <keel-security-row kind="lock" [name]="passwordLabel()" [note]="passwordText()">
            @if (withPassword()) {
              <button
                keelRowAction
                phxButton
                type="button"
                class="act change"
                (click)="changePassword()"
              >
                {{ changeLabel() }}
              </button>
            }
          </keel-security-row>
          @if (withPasskeys()) {
            <keel-security-row [kind]="passkeyKind" [name]="passkeysLabel()">
              @for (line of passkeys(); track line.passkey.id) {
                <div class="key" [attr.data-passkey]="line.passkey.id">
                  <span class="key__text">{{ line.text }}</span>
                  @if (editable()) {
                    <button
                      phxIconButton
                      type="button"
                      size="small"
                      icon="trash-2"
                      class="remove"
                      [label]="line.removeLabel"
                      [title]="line.removeLabel"
                      [loading]="busy() === line.passkey.id"
                      [disabled]="busy() !== null"
                      (click)="removePasskey(line)"
                    ></button>
                  }
                </div>
              }
              @if (addable() && elsewhere(); as href) {
                <a keelRowAction phxButton class="act add" [href]="href">{{ addLabel() }}</a>
              } @else if (addable()) {
                <button
                  keelRowAction
                  phxButton
                  type="button"
                  class="act add"
                  (click)="addPasskey()"
                >
                  {{ addLabel() }}
                </button>
              }
            </keel-security-row>
          }
          @for (line of services(); track line.method.id) {
            <keel-security-row
              #about
              [kind]="line.method.kind"
              [name]="line.method.name"
              [note]="line.note"
              [attr.data-method]="line.method.id"
            >
              @if (line.action === 'link' && elsewhere(); as href) {
                <a
                  keelRowAction
                  phxButton
                  class="act link"
                  [href]="href"
                  [attr.aria-describedby]="about.nameId"
                  [disabled]="busy() !== null"
                >
                  {{ linkLabel() }}
                </a>
              } @else if (line.action !== null) {
                <button
                  keelRowAction
                  phxButton
                  type="button"
                  [class]="'act ' + line.action"
                  [attr.aria-describedby]="about.nameId"
                  [loading]="busy() === line.method.id"
                  [disabled]="busy() !== null"
                  (click)="line.action === 'link' ? link(line.method) : unlink(line.method)"
                >
                  {{ line.action === 'link' ? linkLabel() : unlinkLabel() }}
                </button>
              }
            </keel-security-row>
          }
        }
      }
    </phx-panel>
    <phx-panel
      class="rows"
      padding="compact"
      data-section="totp"
      [title]="totpLabel()"
      [attr.data-enrolled]="enrolled()"
    >
      <keel-security-row kind="phone" [name]="totpAppLabel()" [note]="totpState()">
        @if (enrolled()) {
          <button keelRowAction phxButton type="button" class="act disable" (click)="disable()">
            {{ disableLabel() }}
          </button>
        } @else {
          <button
            keelRowAction
            phxButton
            type="button"
            class="act enroll"
            [loading]="enrolling()"
            [disabled]="enrolling()"
            (click)="enroll()"
          >
            {{ enrollLabel() }}
          </button>
        }
      </keel-security-row>
    </phx-panel>
    <keel-security-address />
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 12px;
      min-height: 0;
    }
    phx-page-header {
      margin-bottom: 4px;
    }
    phx-panel.rows {
      padding: 16px 16px 12px;
    }
    :host ::ng-deep phx-panel.rows > .header {
      margin-bottom: 10px;
    }
    :host ::ng-deep phx-panel.rows > .header .title {
      font: 600 17px/24px var(--phx-font-sans);
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .foreign {
      margin-bottom: 12px;
    }
    .act {
      --phx-control-height: 30px;

      padding: 0 12px;
      font: 400 14px/20px var(--phx-font-sans);
    }
    .key {
      display: flex;
      gap: 4px;
      align-items: center;
    }
    .key__text {
      min-width: 0;
    }
    .remove {
      margin: -3px 0;
    }
  `,
  host: {
    '[attr.data-security]': 'func',
    '[attr.data-ways]': 'ways().phase',
    '(window:pageshow)': 'resume($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelSecurityComponent {
  readonly context = injectKeelViewContext();
  readonly func = this.context.descriptor?.name ?? TOTP_ENROLL;

  private readonly auth = inject(KeelAuth);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly router = inject(Router);
  private readonly modals = inject(PhxModalService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly toasts = inject(PhxToastService);
  private readonly attempts = inject(KeelSignInAttempts);
  private readonly signIn = inject(KeelSignInState);
  private readonly page = inject(KEEL_PAGE_ADDRESS);
  private readonly leave = inject(KEEL_OPEN_EXTERNAL);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly held = signal<OverviewState>({ phase: 'loading' });
  private readonly working = signal(false);
  private readonly acting = signal<string | null>(null);
  private readonly overview = computed(() => {
    const state = this.held();
    return state.phase === 'ready' ? state.overview : null;
  });
  private sequence = 0;
  private gone = false;
  private dialog: PhxModalRef | null = null;
  private patience: ReturnType<typeof setTimeout> | undefined;

  protected readonly passkeyKind = PASSKEY_KIND;
  readonly ways = this.held.asReadonly();
  readonly busy = this.acting.asReadonly();
  readonly enrolling = this.working.asReadonly();
  readonly enrolled = computed(() => this.boot.principal()?.totp === true);

  protected readonly title = computed(() => this.i18n.t(SECURITY_TITLE_KEY));
  protected readonly waysLabel = computed(() => this.i18n.t(SECURITY_WAYS_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly message = computed(() => {
    const state = this.held();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  });
  protected readonly withPassword = computed(() => this.overview()?.password.set === true);
  protected readonly foreign = computed(
    () => this.withPassword() && this.overview()?.editable === false,
  );
  protected readonly foreignText = computed(() => this.i18n.t(OWN_SESSION_KEY));
  protected readonly editable = computed(() => {
    const overview = this.overview();
    return overview !== null && changeable(overview);
  });
  protected readonly passwordLabel = computed(() => this.i18n.t(SECURITY_PASSWORD_KEY));
  protected readonly passwordText = computed(() =>
    this.described((overview) => passwordNote(overview, this.i18n, this.dates), null),
  );
  protected readonly changeLabel = computed(() => this.i18n.t(SECURITY_CHANGE_KEY));
  protected readonly passkeysLabel = computed(() => this.i18n.t(SECURITY_PASSKEYS_KEY));
  protected readonly passkeys = computed(() =>
    this.described((overview) => passkeyLines(overview, this.i18n, this.dates), []),
  );
  protected readonly withPasskeys = computed(
    () => this.overview()?.passkeys.offered === true || this.passkeys().length > 0,
  );
  protected readonly addable = computed(
    () => this.editable() && this.overview()?.passkeys.offered === true && available(),
  );
  protected readonly elsewhere = computed(() => {
    const origin = placeOf(this.overview()?.address, this.page)?.elsewhere ?? null;
    return origin === null ? null : new URL(this.ownPath(), origin).href;
  });
  protected readonly addLabel = computed(() =>
    this.i18n.t(this.passkeys().length > 0 ? SECURITY_ADD_ANOTHER_KEY : SECURITY_ADD_KEY),
  );
  protected readonly services = computed(() =>
    this.described((overview) => serviceLines(overview, this.i18n, this.dates), []),
  );
  protected readonly linkLabel = computed(() => this.i18n.t(SECURITY_LINK_KEY));
  protected readonly unlinkLabel = computed(() => this.i18n.t(SECURITY_UNLINK_KEY));
  protected readonly totpLabel = computed(() => this.i18n.t(SECURITY_TOTP_KEY));
  protected readonly totpAppLabel = computed(() => this.i18n.t(SECURITY_TOTP_APP_KEY));
  protected readonly totpState = computed(() => {
    if (!this.enrolled()) {
      return this.i18n.t(SECURITY_NOT_ENROLLED_KEY);
    }
    return this.described((overview) => {
      const names = trustedNames(overview);
      return names.length > 0
        ? this.i18n.t(SECURITY_ENROLLED_EXCEPT_KEY, { names: names.join(', ') })
        : this.i18n.t(SECURITY_ENROLLED_KEY);
    }, null);
  });
  protected readonly enrollLabel = computed(() => this.i18n.t(SECURITY_ENROLL_KEY));
  protected readonly disableLabel = computed(() => this.i18n.t(SECURITY_DISABLE_KEY));

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      clearTimeout(this.patience);
      this.dialog?.close();
    });
    this.announceLinked();
    void this.load();
  }

  async load(): Promise<void> {
    if (this.gone) {
      return;
    }
    const started = ++this.sequence;
    if (this.held().phase !== 'ready') {
      this.held.set({ phase: 'loading' });
    }
    const envelope = await answered(this.auth.identityOverview());
    if (started !== this.sequence || this.gone) {
      return;
    }
    this.held.set(
      envelope.ok
        ? { phase: 'ready', overview: envelope.data }
        : { phase: 'failed', error: envelope.error },
    );
  }

  changePassword(): void {
    const ref = this.modals.open(KeelPasswordChangeComponent, {
      title: this.i18n.t(PASSWORD_TITLE_KEY),
      width: PASSWORD_MODAL_WIDTH,
    });
    this.dialog = ref;
    ref.afterClosed.subscribe(() => void this.load());
  }

  link(method: OwnMethod): void {
    if (this.busy() !== null) {
      return;
    }
    let target: URL | null = null;
    const request: ConfirmRequest = {
      label: this.linkLabel(),
      suggested: null,
      run: async ({ proof }, step) => {
        const envelope = await answered(this.auth.linkIdentity({ method: method.id, ...proof }));
        if (step.signal.aborted) {
          return { state: 'cancelled' };
        }
        if (!envelope.ok) {
          return { state: 'refused', error: envelope.error };
        }
        step.accepted();
        const { url, state, binder } = envelope.data;
        const address = trustedAddress(url, this.page);
        const saved =
          address !== null &&
          this.attempts.save(state, {
            binder,
            purpose: 'link',
            method: method.id,
            returnTo: this.ownPath(),
            until: Date.now() + ATTEMPT_LIFETIME_MS,
          });
        if (!saved) {
          return refusedWith(RESET_FAILED_KEY);
        }
        target = address;
        return { state: 'done' };
      },
    };
    this.confirm(`${this.linkLabel()} ${method.name}`, request, () => {
      if (target !== null) {
        this.acting.set(method.id);
        this.patience = setTimeout(() => this.release(), LEAVE_PATIENCE_MS);
        this.leave(target.href);
      }
    });
  }

  async unlink(method: OwnMethod): Promise<void> {
    const identity = method.identity;
    if (identity) {
      await this.revoke(method.id, method.kind, SECURITY_UNLINK_KEY, method.name, () =>
        this.auth.unlinkIdentity({ id: identity.id }),
      );
    }
  }

  addPasskey(): void {
    const request: ConfirmRequest = {
      label: this.i18n.t(SECURITY_ADD_KEY),
      suggested: deviceName(navigator.userAgent),
      run: (answer, step) => this.enrolPasskey(answer, step),
    };
    this.confirm(this.passkeysLabel(), request, () => void this.load());
  }

  async removePasskey(line: PasskeyLine): Promise<void> {
    const { id } = line.passkey;
    await this.revoke(id, PASSKEY_KIND, SECURITY_REMOVE_KEY, line.added, () =>
      this.auth.deletePasskey({ id }),
    );
  }

  async enroll(): Promise<void> {
    if (this.working()) {
      return;
    }
    this.working.set(true);
    try {
      const envelope = await firstValueFrom(
        this.context.client.call<Enrolled>(TOTP_ENROLL, {}),
      ).catch((error: unknown): Envelope<Enrolled> => ({ ok: false, error: unreachable(error) }));
      if (!envelope.ok) {
        this.toasts.danger(describeError(this.i18n, envelope.error));
        return;
      }
      const ref = this.modals.open(KeelTotpEnrollComponent, {
        title: this.i18n.t(ENROLL_TITLE_KEY),
        width: MODAL_WIDTH,
        data: envelope.data,
      });
      ref.afterClosed.subscribe(() => void this.refresh());
    } finally {
      this.working.set(false);
    }
  }

  disable(): void {
    const ref = this.modals.open(KeelTotpDisableComponent, {
      title: this.i18n.t(DISABLE_TITLE_KEY),
      width: MODAL_WIDTH,
    });
    ref.afterClosed.subscribe((disabled) => {
      if (disabled === true) {
        void this.refresh();
      }
    });
  }

  private async refresh(): Promise<void> {
    try {
      await this.boot.refresh();
    } catch (error: unknown) {
      this.toasts.danger(describeError(this.i18n, unreachable(error)));
    }
  }

  protected resume(event: PageTransitionEvent): void {
    if (event.persisted) {
      this.release();
    }
  }

  private release(): void {
    clearTimeout(this.patience);
    this.acting.set(null);
  }

  private ownPath(): string {
    return this.router.serializeUrl(screenUrl(this.router, TOTP_ENROLL));
  }

  private announceLinked(): void {
    const linked = this.signIn.takeLinked();
    if (linked !== null) {
      const { name, label } = linked;
      this.toasts.success(
        label === null
          ? this.i18n.t(SECURITY_LINK_DONE_KEY, { name })
          : this.i18n.t(SECURITY_LINK_DONE_AS_KEY, { name, label }),
      );
    }
  }

  private confirm(title: string, request: ConfirmRequest, done: () => void): void {
    const ref = this.modals.open(KeelOwnerConfirmComponent, {
      title,
      width: MODAL_WIDTH,
      data: request,
    });
    this.dialog = ref;
    ref.afterClosed.subscribe((confirmed) => {
      if (confirmed === true && !this.gone) {
        done();
      }
    });
  }

  private async enrolPasskey(
    { proof, name }: ConfirmAnswer,
    step: ConfirmStep,
  ): Promise<ConfirmOutcome> {
    const begun = await answered(this.auth.beginPasskey(proof));
    if (step.signal.aborted) {
      return { state: 'cancelled' };
    }
    if (!begun.ok) {
      return { state: 'refused', error: begun.error };
    }
    step.accepted();
    const made = await create(begun.data, step.signal);
    if (step.signal.aborted || made.state === 'cancelled') {
      return { state: 'cancelled' };
    }
    if (made.state !== 'created') {
      return refusedWith(made.state === 'exists' ? PASSKEY_EXISTS_KEY : PASSKEY_UNSUPPORTED_KEY);
    }
    const added = await answered(this.auth.addPasskey({ name, ...made.passkey }));
    if (added.ok && step.signal.aborted) {
      void this.load();
    }
    return added.ok ? { state: 'done' } : { state: 'refused', error: added.error };
  }

  private async revoke(
    id: string,
    kind: string,
    action: string,
    item: string,
    send: () => Promise<Envelope>,
  ): Promise<void> {
    if (this.busy() !== null) {
      return;
    }
    const label = this.i18n.t(action);
    const confirmed = await this.confirms.confirm({
      title: label,
      text: `${this.i18n.t(CONFIRM_ONE_KEY, { action: label })} ${this.i18n.t(SECURITY_REVOKE_NOTE_KEY)}`,
      items: [item],
      confirmLabel: label,
      destructive: true,
    });
    if (!confirmed || this.gone || this.busy() !== null) {
      return;
    }
    this.acting.set(id);
    try {
      const envelope = await answered(send());
      if (!envelope.ok) {
        this.toasts.danger(describeError(this.i18n, envelope.error));
      }
      await this.load();
    } finally {
      this.acting.set(null);
      this.refocus(id, kind);
    }
  }

  private refocus(id: string, kind: string): void {
    if (this.gone) {
      return;
    }
    afterNextRender(
      () => {
        const focused = this.document.activeElement;
        if (focused === null || focused === this.document.body) {
          this.buttonNear(id, kind)?.focus();
        }
      },
      { injector: this.injector },
    );
  }

  private buttonNear(id: string, kind: string): HTMLElement | null {
    const root = this.host.nativeElement;
    const lines = [...root.querySelectorAll<HTMLElement>('[data-method], [data-passkey]')];
    const rows = [...root.querySelectorAll<HTMLElement>('[data-row]')];
    const own = lines.find(({ dataset }) => [dataset['method'], dataset['passkey']].includes(id));
    return (
      own?.querySelector<HTMLElement>('button, a') ??
      rows.find((row) => row.dataset['row'] === kind)?.querySelector<HTMLElement>('.act') ??
      root.querySelector<HTMLElement>('[data-section="ways"] button')
    );
  }

  private described<T>(read: (overview: IdentityOverview) => T, otherwise: T): T {
    const overview = this.overview();
    return overview === null ? otherwise : read(overview);
  }
}
