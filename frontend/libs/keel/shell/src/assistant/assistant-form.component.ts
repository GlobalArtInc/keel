import {
  ApplicationRef,
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { toObservable } from '@angular/core/rxjs-interop';
import { ReactiveFormsModule, Validators, type FormControl } from '@angular/forms';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import {
  KeelFieldComponent,
  KeelFindingsComponent,
  SAVE_KEY,
  buildForm,
  injectKeelWidgets,
  unreachable,
  type FormField,
  type KeelForm,
} from '@globalart/keel/forms';
import type { CallError, Choice, Descriptor, Envelope, Id } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxLoaderComponent,
  PhxPanelComponent,
  PhxToastService,
  PhxToggleComponent,
} from '@globalart/phoenix-ui';
import { filter, firstValueFrom, merge, take, takeUntil } from 'rxjs';
import {
  ASSISTANT_CREATE,
  ASSISTANT_OPTIONS,
  DEFAULT_DAYS,
  DEFAULT_DAYS_WITH_RIGHTS,
  LIFETIMES,
  PRINCIPAL_CREATE,
  daysLabel,
  expiryAfter,
  netsOf,
  rightsOf,
  textOf,
  type IssuedToken,
} from './assistant';
import { KeelAssistantIssuedComponent } from './assistant-issued.component';

export interface AssistantSheet {
  form: KeelForm;
  name: FormField | null;
  principal: FormField | null;
  expires: FormField | null;
  nets: FormField | null;
  change: FormControl<unknown> | null;
  remove: FormControl<unknown> | null;
}

export type AssistantFormState =
  | { phase: 'loading' }
  | { phase: 'ready'; sheet: AssistantSheet }
  | { phase: 'failed'; error: CallError };

export interface RightRow {
  id: string;
  label: string;
  help: string;
  control: FormControl<unknown>;
  on: boolean;
}

const WORD_PREFIX = 'auth.assistant.';
const CANCEL_KEY = 'phx.cancel';
const OPTIONS_PROBE = 2;
const MINUTE_MS = 60_000;

@Component({
  selector: 'keel-assistant-form',
  imports: [
    ReactiveFormsModule,
    KeelAssistantIssuedComponent,
    KeelFieldComponent,
    KeelFindingsComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxLoaderComponent,
    PhxPanelComponent,
    PhxToggleComponent,
  ],
  template: `
    @if (issued(); as token) {
      <keel-assistant-issued
        [issued]="token"
        [canClose]="confirmClose"
        (closed)="close()"
        (done)="finish()"
      />
    }
    @if (sheet(); as sheet) {
      <phx-form-sheet
        #form
        [canClose]="confirmClose"
        [title]="title()"
        [loading]="sheet.form.pending()"
        (closed)="close()"
        (submitted)="submit()"
      >
        @if (sheet.form.unmapped().length) {
          <keel-findings class="banner" [findings]="sheet.form.unmapped()" />
        }
        <div class="fields">
          @if (sheet.name; as field) {
            <keel-field [field]="field" />
          }
          @if (sheet.principal; as field) {
            <keel-field [field]="field" />
            @if (alone() && creatable()) {
              <div class="under">
                <button
                  phxButton="transparent"
                  type="button"
                  class="create-user"
                  icon="user-plus"
                  (click)="createPrincipal()"
                >
                  {{ word('createUser') }}
                </button>
              </div>
            }
          }
        </div>
        <phx-form-section [title]="word('page.rights')">
          <div class="rights">
            <phx-form-row [label]="word('read')">
              <div class="cell">
                <div class="cell__control" data-control="read">
                  <phx-toggle [checked]="true" disabled [ariaLabel]="word('read')" />
                  <span class="state state_muted">{{ word('switch.always') }}</span>
                </div>
                <p class="help">{{ word('help.read') }}</p>
              </div>
            </phx-form-row>
            <phx-banner status="info" role="note" [title]="word('leaves.title')">
              <p class="line">{{ word('leaves.text') }}</p>
            </phx-banner>
            @for (row of rightRows(); track row.id) {
              <phx-form-row [label]="row.label">
                <div class="cell">
                  <div class="cell__control" [attr.data-control]="row.id">
                    <phx-toggle [formControl]="row.control" [ariaLabel]="row.label" />
                    <span class="state">{{ word(row.on ? 'switch.on' : 'switch.off') }}</span>
                  </div>
                  <p class="help">{{ row.help }}</p>
                </div>
              </phx-form-row>
            }
            @if (writes()) {
              <phx-banner status="warning" data-risk="on" [title]="word('riskOn.title')">
                <p class="line">{{ word('riskOn.text') }}</p>
              </phx-banner>
            } @else {
              <phx-banner status="info" data-risk="off" [title]="word('risk.title')">
                <p class="line">{{ word('risk.text') }}</p>
              </phx-banner>
            }
            <p class="closed">{{ word('closed') }}</p>
          </div>
        </phx-form-section>
        <phx-form-section [title]="word('page.lifetime')">
          <div class="fields">
            @if (sheet.expires; as field) {
              <keel-field [field]="field" />
              <div class="under lifetimes">
                @for (choice of lifetimes(); track choice.days) {
                  <button
                    [phxButton]="choice.days === days() ? 'primary' : 'default'"
                    rounded
                    type="button"
                    [attr.data-days]="choice.days"
                    [attr.aria-pressed]="choice.days === days()"
                    (click)="live(choice.days)"
                  >
                    {{ choice.label }}
                  </button>
                }
              </div>
            }
            @if (sheet.nets; as field) {
              <keel-field [field]="field" />
            }
          </div>
        </phx-form-section>
        <phx-form-footer>
          <button
            phxButton="primary"
            type="button"
            class="save"
            [loading]="sheet.form.pending()"
            [disabled]="sheet.form.pending()"
            (click)="submit()"
          >
            {{ saveLabel() }}
          </button>
          <button
            phxButton
            type="button"
            class="cancel"
            [disabled]="sheet.form.pending()"
            (click)="form.requestClose()"
          >
            {{ cancelLabel() }}
          </button>
        </phx-form-footer>
      </phx-form-sheet>
    }
    @if (failure(); as error) {
      <phx-panel>
        <phx-error [text]="error" [retryLabel]="retryLabel()" (retry)="load()" />
      </phx-panel>
    }
    @if (state().phase === 'loading') {
      <phx-panel
        ><div class="loading"><phx-loader [size]="24" /></div
      ></phx-panel>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    phx-form-sheet {
      flex: 1 1 auto;
      min-height: 0;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .fields,
    .rights {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      min-width: 0;
      container: keel-form / inline-size;
    }
    .under {
      margin-top: calc(8px - var(--phx-form-row-gap, 28px));
      padding-left: calc(var(--phx-form-row-label-width, 200px) + 16px);
    }
    .lifetimes {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .rights phx-form-row {
      max-width: var(--keel-form-control-max, 640px);
    }
    .cell {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px 24px;
      align-items: start;
      align-self: stretch;
      width: 100%;
      min-width: 0;
    }
    .cell__control {
      display: flex;
      gap: 12px;
      align-items: center;
      min-height: var(--phx-control-height);
    }
    .state {
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    .state_muted,
    .help,
    .closed {
      color: var(--phx-ink-muted);
    }
    .help,
    .closed,
    .line {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    phx-form-section {
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
    }
    @container keel-form (min-width: 880px) {
      .rights phx-form-row {
        max-width: none;
      }
      .cell {
        grid-template-columns:
          minmax(
            0,
            calc(
              var(--keel-form-control-max, 640px) - var(--phx-form-row-label-width, 200px) - 16px
            )
          )
          minmax(0, 1fr);
      }
      .help {
        padding-top: calc((var(--phx-control-height) - 18px) / 2);
      }
    }
    @media (max-width: 640px) {
      .under {
        padding-left: 0;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAssistantFormComponent {
  readonly context = injectKeelViewContext();

  private readonly boot = inject(KeelBoot);
  private readonly client = inject(KeelClient);
  private readonly root = inject(ApplicationRef).injector;
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly toasts = inject(PhxToastService);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly widgets = injectKeelWidgets();
  private readonly held = signal<AssistantFormState>({ phase: 'loading' });
  private readonly token = signal<IssuedToken | null>(null);
  private readonly chosen = signal<number | null>(DEFAULT_DAYS);
  private readonly single = signal(false);
  private readonly principals = signal(false);
  private sequence = 0;
  private byHand = false;
  private written = 0;
  private destroyed = false;
  private finished = false;

  readonly state = this.held.asReadonly();
  readonly issued = this.token.asReadonly();
  protected readonly days = this.chosen.asReadonly();
  protected readonly alone = this.single.asReadonly();
  protected readonly creatable = this.principals.asReadonly();
  protected readonly sheet = computed(() => {
    const state = this.held();
    return state.phase === 'ready' && this.token() === null ? state.sheet : null;
  });
  protected readonly failure = computed(() => {
    const state = this.held();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  });
  protected readonly writes = computed(() => {
    const values = this.sheet()?.form.values() ?? {};
    return values['change'] === true || values['remove'] === true;
  });
  protected readonly rightRows = computed<RightRow[]>(() => {
    const sheet = this.sheet();
    if (sheet === null) {
      return [];
    }
    const values = sheet.form.values();
    return (['change', 'remove'] as const).flatMap((id) => {
      const control = sheet[id];
      return control === null
        ? []
        : [
            {
              id,
              label: this.word(id),
              help: this.word(`help.${id}`),
              control,
              on: values[id] === true,
            },
          ];
    });
  });
  protected readonly lifetimes = computed(() =>
    LIFETIMES.map((days) => ({ days, label: daysLabel(this.dates.locale(), days) })),
  );
  protected readonly title = computed(() => this.i18n.t(this.sheet()?.form.title ?? ''));
  protected readonly saveLabel = computed(() =>
    this.i18n.t(this.sheet()?.form.descriptor.ui?.submit ?? SAVE_KEY),
  );
  protected readonly cancelLabel = computed(() => this.i18n.t(CANCEL_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));

  protected readonly confirmClose = (): boolean | Promise<boolean> =>
    !this.unsaved() || (this.workspace?.confirmDiscard?.() ?? true);

  constructor() {
    this.load();
    inject(DestroyRef).onDestroy(() => {
      this.destroyed = true;
      this.drop();
    });
  }

  unsaved(): boolean {
    const shown = this.token() !== null && !this.finished;
    return shown || (this.sheet()?.form.group.dirty ?? false);
  }

  load(): void {
    const started = ++this.sequence;
    this.drop();
    this.held.set({ phase: 'loading' });
    const given = this.context.descriptor;
    const found =
      given === undefined ? this.descriptors.get(ASSISTANT_CREATE) : Promise.resolve(given);
    found.then(
      (descriptor) => {
        if (started === this.sequence && !this.destroyed) {
          this.open(descriptor);
        }
      },
      (error: unknown) => {
        if (started === this.sequence) {
          this.held.set({ phase: 'failed', error: failureOf(error) });
        }
      },
    );
  }

  live(days: number): void {
    const control = this.sheet()?.expires?.control;
    if (control === undefined) {
      return;
    }
    this.byHand = true;
    this.chosen.set(days);
    this.write(control, days);
    control.markAsDirty();
  }

  async submit(): Promise<void> {
    const sheet = this.sheet();
    if (sheet === null || sheet.form.pending() || this.token() !== null) {
      return;
    }
    const owner = this.boot.principal()?.id;
    const envelope = await sheet.form.submit();
    if (envelope === null || !envelope.ok) {
      return;
    }
    if (this.destroyed) {
      this.tellUnseen(sheet.form.title, owner);
      return;
    }
    const data = envelope.data as Record<string, unknown>;
    const secret = textOf(data, 'token');
    if (secret === null) {
      const error = unreachable(new TypeError(`${ASSISTANT_CREATE} answered no token`));
      sheet.form.unmapped.set([{ path: '', ...error }]);
      return;
    }
    await this.show(sheet, secret);
  }

  close(): void {
    this.navigation.leave();
  }

  finish(): void {
    this.finished = true;
    this.close();
  }

  protected createPrincipal(): void {
    void this.navigation.screen({ screen: PRINCIPAL_CREATE, params: {} });
  }

  protected word(name: string): string {
    return this.i18n.t(`${WORD_PREFIX}${name}`);
  }

  private open(descriptor: Descriptor): void {
    this.byHand = false;
    this.chosen.set(DEFAULT_DAYS);
    const form = buildForm(descriptor, {
      mode: 'create',
      params: this.context.params,
      values: { change: false, remove: false, expiresAt: this.stamp(DEFAULT_DAYS) },
      principal: this.boot.principal(),
      widgets: this.widgets,
      client: this.context.client,
    });
    const shown = (name: string): FormField | null => {
      const field = form.field(name);
      return field !== undefined && field.visible() ? field : null;
    };
    const principal = shown('principalId');
    const expires = shown('expiresAt');
    for (const field of [principal, expires]) {
      field?.control.addValidators(Validators.required);
      field?.control.updateValueAndValidity();
    }
    const sheet: AssistantSheet = {
      form,
      name: shown('name'),
      principal:
        principal === null
          ? null
          : {
              ...principal,
              required: signal(true),
              help: computed(() => this.word(this.single() ? 'help.alone' : 'help.principalId')),
            },
      expires:
        expires === null
          ? null
          : {
              ...expires,
              required: signal(true),
              help: computed(() =>
                this.word(this.writes() ? 'help.lifetimeRights' : 'help.lifetimeRead'),
              ),
            },
      nets: shown('ipAllow'),
      change: form.field('change')?.control ?? null,
      remove: form.field('remove')?.control ?? null,
    };
    for (const control of [sheet.change, sheet.remove]) {
      control?.valueChanges.subscribe(() => this.follow(sheet));
    }
    expires?.control.valueChanges.subscribe((value) => this.watch(value));
    this.held.set({ phase: 'ready', sheet });
    if (sheet.principal !== null) {
      void this.probe(sheet);
    }
  }

  private follow(sheet: AssistantSheet): void {
    const control = sheet.expires?.control;
    if (this.byHand || control === undefined) {
      return;
    }
    const writes = sheet.change?.value === true || sheet.remove?.value === true;
    const days = writes ? DEFAULT_DAYS_WITH_RIGHTS : DEFAULT_DAYS;
    this.chosen.set(days);
    this.write(control, days);
  }

  private watch(value: unknown): void {
    const at = typeof value === 'string' ? Date.parse(value) : Number.NaN;
    if (Math.abs(at - this.written) < MINUTE_MS) {
      return;
    }
    this.byHand = true;
    this.chosen.set(null);
  }

  private stamp(days: number): string {
    const value = expiryAfter(new Date(), days);
    this.written = Date.parse(value);
    return value;
  }

  private write(control: FormControl<unknown>, days: number): void {
    control.setValue(this.stamp(days));
  }

  private async probe(sheet: AssistantSheet): Promise<void> {
    this.descriptors.get(PRINCIPAL_CREATE).then(
      () => this.principals.set(true),
      () => this.principals.set(false),
    );
    const envelope = await this.call(ASSISTANT_OPTIONS, { limit: OPTIONS_PROBE });
    if (this.destroyed) {
      return;
    }
    if (!envelope.ok) {
      sheet.form.unmapped.set([{ path: '', ...envelope.error }]);
      return;
    }
    const { data, more } = envelope.data as ChoicesAnswer;
    const caller = this.boot.principal()?.id;
    const own = data.find((choice) => choice.value === caller);
    const control = sheet.principal?.control;
    if (own !== undefined && control !== undefined && !control.value) {
      control.setValue(own.value);
      sheet.principal?.options?.keep(own.value);
    }
    this.single.set(own !== undefined && data.length === 1 && !more);
  }

  private async show(sheet: AssistantSheet, secret: string): Promise<void> {
    const values = sheet.form.group.getRawValue();
    const chosen = textOf(values, 'principalId');
    const caller = this.boot.principal();
    const issued: IssuedToken = {
      token: secret,
      name: textOf(values, 'name') ?? '',
      user: (chosen === null || chosen === caller?.id ? caller?.login : chosen) ?? '',
      rights: rightsOf(values['change'] === true, values['remove'] === true),
      expiresAt: textOf(values, 'expiresAt') ?? '',
      nets: netsOf(values['ipAllow']),
    };
    this.token.set(issued);
    if (chosen === null || chosen === caller?.id) {
      return;
    }
    const envelope = await this.call(ASSISTANT_OPTIONS, { values: [chosen] });
    const login = envelope.ok ? (envelope.data as ChoicesAnswer).data[0]?.label : undefined;
    if (login !== undefined) {
      this.token.set({ ...issued, user: login });
    }
  }

  private tellUnseen(title: string, owner: Id | undefined): void {
    if (this.boot.principal()?.id !== owner) {
      return;
    }
    const toast = this.toasts.warning(this.word('once.unseen'), {
      title: this.i18n.t(title),
      timeout: 0,
      closable: true,
    });
    const replaced = toObservable(this.boot.principal, { injector: this.root }).pipe(
      filter((principal) => principal?.id !== owner),
    );
    merge(this.client.unauthenticated, replaced)
      .pipe(take(1), takeUntil(toast.afterClosed))
      .subscribe(() => toast.close());
  }

  private call(func: string, params: unknown): Promise<Envelope> {
    return firstValueFrom(this.context.client.call(func, params)).catch(
      (error: unknown): Envelope => ({ ok: false, error: failureOf(error) }),
    );
  }

  private drop(): void {
    const state = this.held();
    if (state.phase === 'ready') {
      state.sheet.form.destroy();
    }
  }
}

export interface ChoicesAnswer {
  data: Choice[];
  more: boolean;
}

function failureOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}
