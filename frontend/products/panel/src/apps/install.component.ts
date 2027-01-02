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
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelClient, KeelEvents, KeelI18n, TASK_GET } from '@globalart/keel/client';
import { REQUIRED_KEY, newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError, FieldError } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
  invalidations,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxErrorComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import {
  APP_CATALOG,
  APP_DEFAULTS,
  APP_INSTALL,
  APP_PARAM,
  HOSTING_SHOW,
  HOSTING_ZONE,
  ID_PARAM,
  KEYS,
  NO_USER,
  USER_CREATE,
  appName,
  fieldHintKey,
  fieldKey,
  limitOf,
  mebibytes,
  sizeText,
  type AppBegun,
  type AppDefaults,
  type AppField,
  type AppOffer,
  type HostingApp,
  type HostingZone,
  type SystemInfo,
} from './apps';
import { AppsBusyComponent } from './busy.component';
import { AppsShelf, asked, readSystem } from './gate';
import { AppMeterComponent, type MeterAmounts } from './meter.component';

export interface FieldInput {
  name: string;
  kind: string;
  control: FormControl<string>;
}

export interface InstallForm {
  offer: AppOffer;
  defaults: AppDefaults;
  fields: FieldInput[];
}

export interface InstallRequest {
  app: string;
  domain: string;
  user: string;
  fields: Record<string, string>;
  dnsRecord: boolean;
  ip?: string;
}

export interface Attempt {
  body: string;
  key: string;
}

const LOGIN_KIND = 'login';
const FORBIDDEN_LOGIN = 'admin';
const USER_EVENTS = 'hosting.user.*';
const FOCUSABLE = 'input, textarea, button, [tabindex]';

@Component({
  selector: 'panel-apps-install',
  imports: [
    AppMeterComponent,
    AppsBusyComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxErrorComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxLoaderComponent,
    PhxSelectComponent,
    ReactiveFormsModule,
  ],
  providers: [AppsShelf],
  host: { '(window:beforeunload)': 'warnUnsaved($event)' },
  template: `
    <phx-form-sheet
      #sheet
      [title]="title()"
      [closable]="closable()"
      [loading]="pending()"
      [canClose]="canClose"
      (closed)="leave()"
      (submitted)="submit()"
    >
      <div class="sheet">
        @switch (shelf.state().phase) {
          @case ('loading') {
            <div class="loading"><phx-loader [size]="24" /></div>
          }
          @case ('failed') {
            <phx-error [text]="failureText()" [retryLabel]="t(retry)" (retry)="load()" />
          }
          @case ('ready') {
            @if (app(); as app) {
              @switch (containers()) {
                @case ('off') {
                  <phx-banner class="gate" status="info" [title]="t(keys.gateTitle)">
                    {{ t(keys.gateText, named()) }}
                    <button
                      phxBannerActions
                      phxButton="primary"
                      type="button"
                      class="go"
                      [loading]="shelf.enabling()"
                      [disabled]="!shelf.enableable()"
                      (click)="shelf.enable()"
                    >
                      {{ t(keys.gateGo) }}
                    </button>
                  </phx-banner>
                }
                @case ('enabling') {
                  <panel-apps-busy [task]="shelf.progress()" />
                }
                @case ('failed') {
                  <phx-banner class="failed" status="danger" [title]="t(keys.gateFailed)">
                    {{ t(keys.gateFailedText, named()) }}
                    @if (taskId(); as task) {
                      <button
                        phxBannerActions
                        phxButton
                        type="button"
                        class="details"
                        (click)="openTask(task)"
                      >
                        {{ t(keys.gateDetails) }}
                      </button>
                    }
                    <button
                      phxBannerActions
                      phxButton
                      type="button"
                      class="again"
                      [loading]="shelf.enabling()"
                      [disabled]="!shelf.enableable()"
                      (click)="shelf.enable()"
                    >
                      {{ t(keys.gateAgain) }}
                    </button>
                  </phx-banner>
                }
                @case ('missing') {
                  <phx-banner class="missing" status="warning" [title]="t(keys.missingTitle)">
                    {{ t(keys.missingText) }}
                  </phx-banner>
                }
                @case ('on') {
                  @if (formFailure(); as failure) {
                    <phx-error
                      [text]="describe(failure)"
                      [retryLabel]="t(retry)"
                      (retry)="load()"
                    />
                  } @else if (form(); as form) {
                    @if (!app.fits) {
                      <phx-banner
                        class="unfit"
                        status="danger"
                        [title]="t(keys.refusedTitle, named())"
                      >
                        {{ unfit() }}
                      </phx-banner>
                    }
                    @for (blocker of blockers(); track blocker.key) {
                      <phx-banner class="blocker" status="danger" [title]="blocker.text" />
                    }
                    @if (refusal(); as refusal) {
                      <phx-banner class="refused" status="danger" [title]="t(keys.formRefused)">
                        {{ refusal }}
                      </phx-banner>
                    }

                    <phx-form-section [title]="t(keys.formSite)">
                      <phx-form-row
                        [label]="t(keys.formDomain)"
                        [description]="t(keys.formDomainHint, named())"
                        required
                        data-field="domain"
                      >
                        <div
                          class="field"
                          [attr.data-invalid]="invalid('domain')"
                          (focusout)="askZone()"
                        >
                          <phx-input
                            [formControl]="domain"
                            autocomplete="off"
                            [error]="errorOf('domain')"
                            width="full"
                          />
                        </div>
                      </phx-form-row>
                      <phx-form-row
                        [label]="t(keys.formUser)"
                        [description]="t(keys.formUserHint)"
                        required
                        data-field="user"
                      >
                        <div class="field" [attr.data-invalid]="invalid('user')">
                          <phx-select
                            [formControl]="user"
                            [options]="users()"
                            [placeholder]="t(keys.formUserPick)"
                            [error]="noUser() ?? errorOf('user')"
                            width="full"
                          />
                          @if (noUser() !== null) {
                            <button
                              phxButton
                              type="button"
                              icon="plus"
                              class="create-user"
                              (click)="createUser()"
                            >
                              {{ t(keys.formUserCreate) }}
                            </button>
                          }
                        </div>
                      </phx-form-row>
                      <phx-form-row
                        [label]="t(keys.formCertificate)"
                        [description]="t(keys.formCertificateHint)"
                        data-field="certificate"
                      >
                        <p class="given">{{ t(keys.formCertificateText) }}</p>
                      </phx-form-row>
                      @if (zone(); as zone) {
                        <phx-form-row
                          [label]="t(keys.formDns)"
                          [description]="t(keys.formDnsHint)"
                          data-field="dns"
                        >
                          <div class="field" [attr.data-invalid]="invalid('ip')">
                            <phx-checkbox
                              [formControl]="dns"
                              [label]="t(keys.formDnsAdd, { zone })"
                            />
                            @if (errorOf('ip'); as error) {
                              <p class="wrong">{{ error }}</p>
                            }
                          </div>
                        </phx-form-row>
                      }
                    </phx-form-section>

                    <phx-form-section [title]="app.name">
                      @for (field of form.fields; track field.name) {
                        <phx-form-row
                          [label]="t(fieldLabel(field.name))"
                          [description]="t(fieldHint(field.name), named())"
                          required
                          [attr.data-field]="field.name"
                        >
                          <div class="field" [attr.data-invalid]="invalid('fields.' + field.name)">
                            <phx-input
                              [formControl]="field.control"
                              autocomplete="off"
                              [error]="errorOf('fields.' + field.name)"
                              width="full"
                            />
                          </div>
                        </phx-form-row>
                      }
                      <phx-form-row
                        [label]="t(keys.formPassword)"
                        [description]="t(keys.formPasswordHint, named())"
                        data-field="password"
                      >
                        <p class="given">{{ t(keys.formPasswordText) }}</p>
                      </phx-form-row>
                    </phx-form-section>

                    <div class="memory">
                      <panel-app-meter
                        [name]="t(keys.formMemory)"
                        [amounts]="memory()"
                        [addKey]="keys.meterAdds"
                        [app]="app.name"
                      />
                      @for (warning of warnings(); track warning.key) {
                        <p class="warning">{{ warning.text }}</p>
                      } @empty {
                        @if (app.fits && memory() !== null) {
                          <p class="enough">{{ t(keys.formMemoryEnough) }}</p>
                        }
                      }
                    </div>

                    <phx-banner class="nocopy" status="warning" [title]="t(keys.nocopyTitle)">
                      {{ t(keys.nocopyText, named()) }}
                    </phx-banner>
                  } @else {
                    <div class="loading"><phx-loader [size]="24" /></div>
                  }
                }
              }
            } @else {
              <phx-banner class="unknown" status="warning" [title]="t(keys.unknownApp)" />
            }
          }
        }
      </div>

      @if (form() !== null && containers() === 'on') {
        <phx-form-footer>
          <button
            phxButton="primary"
            type="button"
            class="install"
            [loading]="pending()"
            [disabled]="!ready()"
            (click)="submit()"
          >
            {{ t(keys.install) }}
          </button>
          <button
            phxButton
            type="button"
            class="cancel"
            [disabled]="pending()"
            (click)="sheet.requestClose()"
          >
            {{ t(keys.cancel) }}
          </button>
        </phx-form-footer>
      }
    </phx-form-sheet>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    .sheet {
      display: flex;
      flex-direction: column;
      gap: 16px;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    phx-banner,
    panel-apps-busy {
      display: block;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .field {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: flex-start;
      width: 100%;
      min-width: 0;
    }
    .field phx-input,
    .field phx-select {
      align-self: stretch;
    }
    .given,
    .warning,
    .enough,
    .wrong {
      margin: 0;
    }
    .wrong {
      color: var(--phx-danger);
    }
    .warning {
      margin-top: 12px;
      color: var(--phx-warning);
    }
    .enough {
      display: flex;
      gap: 8px;
      align-items: center;
      margin-top: 12px;
    }
    .enough::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-success);
      border-radius: var(--phx-radius-full);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppsInstallComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly context = injectKeelViewContext();
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly destroyRef = inject(DestroyRef);
  protected readonly shelf = inject(AppsShelf);

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly fieldLabel = fieldKey;
  protected readonly fieldHint = fieldHintKey;
  private readonly id = String(this.context.params[APP_PARAM] ?? '');

  protected readonly domain = new FormControl('', { nonNullable: true });
  protected readonly user = new FormControl('', { nonNullable: true });
  protected readonly dns = new FormControl(true, { nonNullable: true });

  protected readonly form = signal<InstallForm | null>(null);
  protected readonly formFailure = signal<CallError | null>(null);
  protected readonly zone = signal<string | null>(null);
  protected readonly pending = signal(false);
  private readonly system = signal<SystemInfo | null>(null);
  private readonly refused = signal<ReadonlyMap<string, FieldError>>(new Map());
  private readonly general = signal<readonly string[]>([]);

  private attempt: Attempt | null = null;
  private asked: string | null = null;
  private asking: Promise<void> = Promise.resolve();
  private done = false;

  protected readonly app = computed<HostingApp | null>(
    () => this.shelf.catalog()?.apps.find((app) => app.id === this.id) ?? null,
  );
  protected readonly containers = computed(() => this.shelf.catalog()?.containers ?? null);
  protected readonly taskId = computed(() => this.shelf.catalog()?.task?.id ?? null);
  protected readonly named = computed(() => ({ app: appName(this.id) }));
  protected readonly title = computed(() => this.i18n.t(KEYS.formTitle, this.named()));
  protected readonly closable = computed(() => this.workspace?.canLeave() ?? true);
  protected readonly failureText = computed(() => {
    const state = this.shelf.state();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : '';
  });

  protected readonly users = computed<PhxSelectOption<string>[]>(() =>
    (this.form()?.defaults.users ?? []).map(({ value, label }) => ({ value, label })),
  );
  protected readonly noUser = computed(
    () => this.form()?.defaults.blockers.find((blocker) => blocker.key === NO_USER)?.text ?? null,
  );
  protected readonly blockers = computed(
    () => this.form()?.defaults.blockers.filter((blocker) => blocker.key !== NO_USER) ?? [],
  );
  protected readonly warnings = computed(() => this.form()?.defaults.warnings ?? []);
  protected readonly ready = computed(
    () => this.app()?.fits === true && this.blockers().length === 0 && !this.pending(),
  );

  protected readonly memory = computed<MeterAmounts | null>(() => {
    const form = this.form();
    const memory = this.system()?.memory ?? null;
    if (form === null || memory === null) {
      return null;
    }
    return {
      capacity: mebibytes(memory.total),
      used: mebibytes(memory.used),
      add: limitOf(form.offer.limits),
    };
  });

  protected readonly unfit = computed(() => {
    const app = this.app();
    if (app === null || app.reason !== 'memory') {
      return this.i18n.t(KEYS.unfitUnknown);
    }
    const total = this.system()?.memory?.total;
    return total === undefined
      ? this.i18n.t(KEYS.offerUnfit)
      : this.i18n.t(KEYS.unfitMemory, { size: sizeText(this.i18n, mebibytes(total)) });
  });

  protected readonly refusal = computed(() => {
    const general = this.general();
    const parts = this.refused().size > 0 ? [this.i18n.t(KEYS.formRefusedText)] : [];
    parts.push(...general);
    return parts.length === 0 ? null : parts.join(' ');
  });

  readonly canClose = (): boolean | Promise<boolean> =>
    !this.unsaved() || (this.workspace?.confirmDiscard?.() ?? true);

  constructor() {
    this.domain.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
      this.clear('domain');
      this.forgetZone();
    });
    this.user.valueChanges.pipe(takeUntilDestroyed()).subscribe(() => {
      this.clear('user');
      this.fillLogin();
      this.forgetZone();
      void this.askZone();
    });
    invalidations(inject(KeelEvents).dataInvalidate$, () => [USER_EVENTS])
      .pipe(takeUntilDestroyed())
      .subscribe(() => void this.readDefaults());
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.load());
    void this.load();
  }

  t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  unsaved(): boolean {
    if (this.done) {
      return false;
    }
    const controls = [this.domain, this.user, this.dns];
    const fields = this.form()?.fields.map((field) => field.control) ?? [];
    return [...controls, ...fields].some((control) => control.dirty);
  }

  warnUnsaved(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  invalid(path: string): '' | null {
    return this.refused().has(path) ? '' : null;
  }

  errorOf(path: string): string | null {
    const finding = this.refused().get(path);
    return finding === undefined
      ? null
      : this.i18n.t(finding.key ?? finding.code ?? '', finding.params);
  }

  async load(): Promise<void> {
    void this.readServer();
    await this.shelf.load();
    if (this.containers() === 'on' && this.app() !== null) {
      await this.readForm();
    }
  }

  leave(): void {
    this.navigation.leave();
  }

  openTask(id: string): void {
    void this.navigation.screen({ screen: TASK_GET, params: { id } });
  }

  createUser(): void {
    void this.navigation.screen({ screen: USER_CREATE, params: {} });
  }

  askZone(): Promise<void> {
    const defaults = this.form()?.defaults;
    const domain = this.domain.value.trim().toLowerCase();
    const user = this.user.value;
    if (!defaults?.dnsOffered || !defaults.ip || domain === '' || user === '') {
      return Promise.resolve();
    }
    const question = `${user} ${domain}`;
    if (question !== this.asked) {
      this.asked = question;
      this.asking = this.readZone(question, domain, user);
    }
    return this.asking;
  }

  async submit(): Promise<void> {
    const form = this.form();
    if (form === null || !this.ready() || this.containers() !== 'on') {
      return;
    }
    this.general.set([]);
    const missing = this.missing(form);
    this.refused.set(new Map(missing.map((finding) => [finding.path, finding])));
    if (missing.length > 0) {
      this.focusInvalid();
      return;
    }
    this.pending.set(true);
    await this.askZone();
    const body = this.body(form);
    const text = JSON.stringify(body);
    if (this.attempt?.body !== text) {
      this.attempt = { body: text, key: newIdempotencyKey() };
    }
    const { envelope, silent } = await asked<AppBegun>(this.client, APP_INSTALL, body, {
      idempotencyKey: this.attempt.key,
    });
    this.pending.set(false);
    if (!envelope.ok) {
      if (!silent) {
        this.attempt = null;
      }
      this.refuse(envelope.error, form);
      return;
    }
    this.done = true;
    if (!this.destroyRef.destroyed) {
      void this.navigation.replace({
        screen: HOSTING_SHOW,
        params: { [ID_PARAM]: envelope.data.id },
      });
    }
  }

  private body(form: InstallForm): InstallRequest {
    const ip = form.defaults.ip ?? null;
    const dnsRecord = this.zone() !== null && ip !== null && this.dns.value;
    return {
      app: this.id,
      domain: this.domain.value.trim(),
      user: this.user.value,
      fields: Object.fromEntries(
        form.fields.map((field) => [field.name, field.control.value.trim()]),
      ),
      dnsRecord,
      ...(dnsRecord && ip !== null ? { ip } : {}),
    };
  }

  private missing(form: InstallForm): FieldError[] {
    const entries: [string, string][] = [
      ['domain', this.domain.value],
      ['user', this.user.value],
      ...form.fields.map((field): [string, string] => [
        `fields.${field.name}`,
        field.control.value,
      ]),
    ];
    return entries
      .filter(([, value]) => value.trim() === '')
      .map(([path]) => ({ path, key: REQUIRED_KEY }));
  }

  private refuse(error: CallError, form: InstallForm): void {
    const places = new Set([
      'domain',
      'user',
      ...(this.zone() === null ? [] : ['ip']),
      ...form.fields.map((field) => `fields.${field.name}`),
    ]);
    const findings: FieldError[] = error.fields?.length ? error.fields : [{ path: '' }];
    const placed = new Map<string, FieldError>();
    let unplaced = false;
    for (const finding of findings) {
      if (places.has(finding.path)) {
        placed.set(
          finding.path,
          finding.key || finding.code
            ? finding
            : { ...finding, key: error.key, params: finding.params ?? error.params },
        );
      } else {
        unplaced = true;
      }
    }
    this.refused.set(placed);
    this.general.set(unplaced ? [describeError(this.i18n, error)] : []);
    this.focusInvalid();
  }

  private clear(path: string): void {
    if (this.refused().has(path)) {
      const next = new Map(this.refused());
      next.delete(path);
      this.refused.set(next);
    }
  }

  private focusInvalid(): void {
    afterNextRender(
      () => {
        this.element.nativeElement
          .querySelector('[data-invalid]')
          ?.querySelector<HTMLElement>(FOCUSABLE)
          ?.focus();
      },
      { injector: this.injector },
    );
  }

  private forgetZone(): void {
    this.asked = null;
    this.zone.set(null);
  }

  private async readZone(question: string, domain: string, user: string): Promise<void> {
    const { envelope } = await asked<HostingZone>(this.client, HOSTING_ZONE, { domain, user });
    if (question === this.asked) {
      this.zone.set(envelope.ok ? (envelope.data.zone ?? null) : null);
    }
  }

  private fillLogin(): void {
    const name = this.users().find((option) => option.value === this.user.value)?.label ?? '';
    for (const field of this.form()?.fields ?? []) {
      if (field.kind === LOGIN_KIND && field.control.pristine) {
        field.control.setValue(name === FORBIDDEN_LOGIN ? '' : name);
      }
    }
  }

  private async readServer(): Promise<void> {
    this.system.set(await readSystem(this.client));
  }

  private async readForm(): Promise<void> {
    if (this.form() !== null) {
      await this.readDefaults();
      return;
    }
    this.formFailure.set(null);
    const [offers, defaults] = await Promise.all([
      asked<AppOffer[]>(this.client, APP_CATALOG, {}),
      asked<AppDefaults>(this.client, APP_DEFAULTS, { app: this.id }),
    ]);
    if (!offers.envelope.ok) {
      this.formFailure.set(offers.envelope.error);
      return;
    }
    if (!defaults.envelope.ok) {
      this.formFailure.set(defaults.envelope.error);
      return;
    }
    const offer = offers.envelope.data.find((entry) => entry.id === this.id);
    if (offer === undefined) {
      return;
    }
    const fields = offer.fields.map((field) => this.input(field));
    this.form.set({ offer, defaults: defaults.envelope.data, fields });
    this.chooseOnlyUser();
  }

  private input({ name, kind, default: preset }: AppField): FieldInput {
    const control = new FormControl(preset ?? '', { nonNullable: true });
    control.valueChanges
      .pipe(takeUntilDestroyed(this.destroyRef))
      .subscribe(() => this.clear(`fields.${name}`));
    return { name, kind, control };
  }

  private async readDefaults(): Promise<void> {
    const form = this.form();
    if (form === null) {
      return;
    }
    const { envelope } = await asked<AppDefaults>(this.client, APP_DEFAULTS, { app: this.id });
    if (envelope.ok) {
      this.form.set({ ...form, defaults: envelope.data });
      this.chooseOnlyUser();
    }
  }

  private chooseOnlyUser(): void {
    const users = this.users();
    if (this.user.value === '' && users.length === 1) {
      this.user.setValue(users[0].value);
    }
  }
}
