import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import {
  KeelBoot,
  KeelCallError,
  KeelDescriptors,
  KeelI18n,
  keyedOptions,
  type CallOptions,
} from '@globalart/keel/client';
import {
  KeelFindingsComponent,
  KeelPageComponent,
  SAVE_KEY,
  applyCallError,
  bodyOf,
  buildForm,
  findingsOf,
  injectKeelWidgets,
  isEmptyValue,
  markAllTouched,
  newIdempotencyKey,
  toldError,
  unreachable,
  type FormField,
  type FormPage,
  type KeelForm,
} from '@globalart/keel/forms';
import type { CallError, Descriptor, Envelope, FieldError } from '@globalart/keel/meta';
import {
  DONE_KEY,
  KEEL_WORKSPACE,
  KeelNavigation,
  NOT_FOUND_KEY,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxErrorComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPanelComponent,
  PhxToastService,
  type PhxStatus,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import {
  DEFAULT_METHOD_KIND,
  METHOD_ADD_KEY,
  METHOD_ALWAYS_UPDATED,
  METHOD_CHECK,
  METHOD_CHECK_ACTION_KEY,
  METHOD_CHECK_PREFIX,
  METHOD_CREATE,
  METHOD_GET,
  METHOD_GROUPS_PREFIX,
  METHOD_NEW,
  METHOD_REDIRECT_HELP_KEY,
  METHOD_REDIRECT_KEY,
  METHOD_SECRET_FIELDS,
  METHOD_SILENT_VERDICT,
  METHOD_UPDATE,
  isCheckAnswer,
  isFreshMethod,
  isStoredMethod,
  methodValuesOf,
  type CheckAnswer,
  type FreshMethod,
  type StoredMethod,
} from './method';
import { KeelMethodCardsComponent } from './method-cards.component';

export type MethodState =
  | { phase: 'loading' }
  | { phase: 'ready'; form: KeelForm; stored: StoredMethod | null }
  | { phase: 'failed'; error: CallError };

export type FreshState =
  | { phase: 'pending' }
  | { phase: 'ready'; method: FreshMethod }
  | { phase: 'failed'; error: CallError };

export type MethodWork = 'save' | 'check';

export interface MethodVerdict {
  answer: CheckAnswer;
  grouped: boolean;
}

const CANCEL_KEY = 'phx.cancel';
const CONNECTION_PAGE = 'connection';
const NO_KEY: CallError = { code: 'not_found', key: NOT_FOUND_KEY };
const STATUSES: Readonly<Record<CheckAnswer['client'], PhxStatus>> = {
  accepted: 'success',
  refused: 'danger',
  unknown: 'warning',
};

@Component({
  selector: 'keel-method-form',
  imports: [
    ReactiveFormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxClipboardComponent,
    PhxErrorComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPanelComponent,
    KeelFindingsComponent,
    KeelPageComponent,
    KeelMethodCardsComponent,
  ],
  template: `
    @switch (state().phase) {
      @case ('loading') {
        <phx-panel
          ><div class="loading"><phx-loader [size]="24" /></div
        ></phx-panel>
      }
      @case ('failed') {
        @if (failure().code === 'not_found') {
          <phx-not-found [title]="notFoundTitle()" [text]="message()" [actionLabel]="null" />
        } @else {
          <phx-panel>
            <phx-error [text]="message()" [retryLabel]="retryLabel()" (retry)="load()" />
          </phx-panel>
        }
      }
      @case ('ready') {
        <phx-form-sheet
          #sheet
          [canClose]="confirmClose"
          [title]="title()"
          [loading]="work() !== null"
          (closed)="close()"
          (submitted)="save()"
        >
          @if (findings().length) {
            <keel-findings class="banner" [findings]="findings()" />
          }
          @if (creating()) {
            <keel-method-cards class="cards" [selected]="kind()" (chosen)="choose($event)" />
          }
          @for (page of pages(); track page.id) {
            <phx-form-section
              [title]="labelOf(page)"
              [open]="isOpen(page.id)"
              (openChange)="setOpen(page.id, $event)"
            >
              <keel-page [page]="page" />
              @if (page.id === connection && redirect() !== null) {
                <div class="address" data-redirect>
                  <phx-form-row [label]="redirectLabel()">
                    <div class="address__cell">
                      <phx-input [formControl]="redirectControl" readonly width="full">
                        <phx-clipboard phxSuffix [text]="redirect() ?? ''" />
                      </phx-input>
                      <p class="help">{{ redirectHelp() }}</p>
                    </div>
                  </phx-form-row>
                </div>
              }
            </phx-form-section>
          }
          @if (verdict(); as verdict) {
            <phx-banner
              class="verdict"
              role="status"
              [status]="statusOf(verdict)"
              [attr.data-client]="verdict.answer.client"
            >
              <p class="line">{{ clientLine(verdict) }}</p>
              @if (verdict.grouped) {
                <p class="line" data-groups>{{ groupsLine(verdict) }}</p>
              }
            </phx-banner>
          }
          <phx-form-footer>
            <button
              phxButton="primary"
              type="button"
              class="save"
              [loading]="work() === 'save'"
              [disabled]="work() !== null || blocked()"
              (click)="save()"
            >
              {{ saveLabel() }}
            </button>
            <button
              phxButton
              type="button"
              class="check"
              icon="plug"
              [loading]="work() === 'check'"
              [disabled]="work() !== null || blocked()"
              (click)="check()"
            >
              {{ checkLabel() }}
            </button>
            <button
              phxButton
              type="button"
              class="cancel"
              [disabled]="work() !== null"
              (click)="sheet.requestClose()"
            >
              {{ cancelLabel() }}
            </button>
          </phx-form-footer>
        </phx-form-sheet>
      }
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
    .verdict {
      display: block;
    }
    .line {
      margin: 0;
      overflow-wrap: anywhere;
    }
    phx-form-section {
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
    }
    phx-form-section ::ng-deep .header {
      gap: 12px;
      height: auto;
      padding: 0;
      background-color: transparent;
      border-radius: var(--phx-radius-small);
    }
    @media (hover: hover) {
      phx-form-section ::ng-deep .header:hover {
        background-color: transparent;
      }
    }
    phx-form-section ::ng-deep .header:focus-visible {
      background-color: transparent;
    }
    phx-form-section ::ng-deep .title {
      flex: 0 1 auto;
      font: var(--phx-heading-18);
    }
    phx-form-section ::ng-deep .extra {
      flex: 1 1 auto;
    }
    phx-form-section ::ng-deep .chevron {
      order: -1;
    }
    .address {
      container: keel-method / inline-size;
    }
    .address phx-form-row {
      max-width: var(--keel-form-control-max, 640px);
    }
    .address__cell {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px 24px;
      align-items: start;
      align-self: stretch;
      width: 100%;
      min-width: 0;
    }
    .help {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    @container keel-method (min-width: 880px) {
      .address phx-form-row {
        max-width: none;
      }
      .address__cell {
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
  `,
  host: {
    '[attr.data-method]': 'func',
    '[attr.data-phase]': 'state().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelMethodFormComponent {
  readonly context = injectKeelViewContext();
  readonly func =
    this.context.descriptor?.name ??
    (isEmptyValue(this.context.params['id']) ? METHOD_CREATE : METHOD_UPDATE);

  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly toasts = inject(PhxToastService);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly widgets = injectKeelWidgets();
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly held = signal<MethodState>({ phase: 'loading' });
  private readonly fresh = signal<FreshState>({ phase: 'pending' });
  private readonly folded = signal<Readonly<Record<string, boolean>>>({});
  private readonly busy = signal<MethodWork | null>(null);
  private readonly checked = signal<MethodVerdict | null>(null);
  private sequence = 0;
  private asked = 0;
  private destroyed = false;
  private idempotencyKey: string | null = null;

  readonly state = this.held.asReadonly();
  protected readonly work = this.busy.asReadonly();
  protected readonly verdict = this.checked.asReadonly();
  protected readonly connection = CONNECTION_PAGE;
  protected readonly redirectControl = new FormControl('', { nonNullable: true });

  private readonly ready = computed(() => {
    const state = this.held();
    if (state.phase !== 'ready') {
      throw new TypeError(`the form of ${this.func} is not ready`);
    }
    return state;
  });
  protected readonly failure = computed(() => {
    const state = this.held();
    if (state.phase !== 'failed') {
      throw new TypeError(`the form of ${this.func} did not fail`);
    }
    return state.error;
  });
  protected readonly creating = computed(() => this.ready().form.mode === 'create');
  protected readonly kind = computed(() => String(this.ready().form.values()['kind'] ?? ''));
  private readonly clientChanged = computed(() => {
    const { form, stored } = this.ready();
    return (
      stored !== null && String(form.values()['clientId'] ?? '') !== String(stored.clientId ?? '')
    );
  });
  protected readonly pages = computed<FormPage[]>(() => {
    const hidden = new Set<string>();
    if (this.creating()) {
      hidden.add('kind');
    }
    if (!this.clientChanged()) {
      hidden.add('links');
    }
    return this.ready()
      .form.visiblePages()
      .map((page) => ({
        ...page,
        fields: page.fields.filter((field) => !hidden.has(field.name)),
      }));
  });
  protected readonly redirect = computed(() => {
    const state = this.held();
    if (state.phase !== 'ready') {
      return null;
    }
    if (state.stored !== null) {
      return state.stored.redirect ?? null;
    }
    const fresh = this.fresh();
    return fresh.phase === 'ready' ? fresh.method.redirect : null;
  });
  protected readonly blocked = computed(() => this.creating() && this.fresh().phase !== 'ready');
  protected readonly findings = computed<FieldError[]>(() => {
    const fresh = this.fresh();
    const unmapped = this.ready().form.unmapped();
    if (!this.creating() || fresh.phase !== 'failed') {
      return [...unmapped];
    }
    const { code, key, params } = fresh.error;
    return [{ path: '', code, key, params }, ...unmapped];
  });
  protected readonly title = computed(() => this.i18n.t(this.ready().form.title));
  protected readonly saveLabel = computed(() => {
    const own = this.creating() ? METHOD_ADD_KEY : SAVE_KEY;
    return this.i18n.t(this.ready().form.descriptor.ui?.submit ?? own);
  });
  protected readonly checkLabel = computed(() => this.i18n.t(METHOD_CHECK_ACTION_KEY));
  protected readonly cancelLabel = computed(() => this.i18n.t(CANCEL_KEY));
  protected readonly redirectLabel = computed(() => this.i18n.t(METHOD_REDIRECT_KEY));
  protected readonly redirectHelp = computed(() => this.i18n.t(METHOD_REDIRECT_HELP_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly notFoundTitle = computed(() => this.i18n.t(NOT_FOUND_KEY));
  protected readonly message = computed(() => describeError(this.i18n, this.failure()));

  protected readonly confirmClose = (): boolean | Promise<boolean> =>
    !this.unsaved() || (this.workspace?.confirmDiscard?.() ?? true);

  constructor() {
    effect(() => {
      const redirect = this.redirect() ?? '';
      untracked(() => this.redirectControl.setValue(redirect));
    });
    effect((onCleanup) => {
      const state = this.held();
      if (state.phase !== 'ready') {
        return;
      }
      const subscription = state.form.group.valueChanges.subscribe(() => this.checked.set(null));
      onCleanup(() => subscription.unsubscribe());
    });
    this.load();
    inject(DestroyRef).onDestroy(() => {
      this.destroyed = true;
      this.drop();
    });
  }

  unsaved(): boolean {
    const state = this.held();
    return state.phase === 'ready' && state.form.group.dirty;
  }

  load(): void {
    const started = ++this.sequence;
    this.drop();
    const editing = this.func === METHOD_UPDATE;
    const id = this.context.params['id'];
    if (editing && (typeof id !== 'string' || id === '')) {
      this.held.set({ phase: 'failed', error: NO_KEY });
      return;
    }
    this.held.set({ phase: 'loading' });
    Promise.all([this.descriptor(), editing ? this.read(id) : Promise.resolve(null)]).then(
      ([descriptor, stored]) => {
        if (started !== this.sequence || this.destroyed) {
          return;
        }
        const form = buildForm(descriptor, {
          mode: stored === null ? 'create' : 'edit',
          params: this.context.params,
          values: stored === null ? { kind: DEFAULT_METHOD_KIND } : methodValuesOf(stored),
          principal: this.boot.principal(),
          widgets: this.widgets,
          client: this.context.client,
        });
        this.held.set({ phase: 'ready', form, stored });
        if (stored === null) {
          void this.ask(DEFAULT_METHOD_KIND);
        }
      },
      (error: unknown) => {
        if (started === this.sequence) {
          this.held.set({ phase: 'failed', error: failureOf(error) });
        }
      },
    );
  }

  choose(kind: string): void {
    const state = this.held();
    if (state.phase !== 'ready' || this.busy() !== null) {
      return;
    }
    const moved = kind !== this.kind();
    if (!moved && this.fresh().phase !== 'failed') {
      return;
    }
    if (moved) {
      this.forgetSecrets(state.form);
    }
    state.form.group.controls['kind']?.setValue(kind);
    state.form.unmapped.set([]);
    void this.ask(kind);
  }

  async save(): Promise<void> {
    const state = this.held();
    if (state.phase !== 'ready' || this.busy() !== null || this.blocked()) {
      return;
    }
    const { form } = state;
    if (!this.prepare(form)) {
      return;
    }
    this.idempotencyKey ??= newIdempotencyKey();
    this.busy.set('save');
    const options = keyedOptions(form.descriptor, this.idempotencyKey);
    const envelope = await this.call(this.func, this.body(form), options);
    this.busy.set(null);
    if (!envelope.ok) {
      if (this.destroyed) {
        this.toasts.danger(describeError(this.i18n, toldError(envelope.error)), {
          title: this.i18n.t(form.title),
        });
      } else {
        this.refused(form, envelope.error);
      }
      return;
    }
    this.idempotencyKey = null;
    this.toasts.success(this.i18n.t(DONE_KEY, { action: this.i18n.t(form.title) }));
    if (this.destroyed) {
      return;
    }
    this.forgetSecrets(form);
    form.group.markAsPristine();
    this.navigation.leave();
  }

  async check(): Promise<void> {
    const state = this.held();
    if (state.phase !== 'ready' || this.busy() !== null || this.blocked()) {
      return;
    }
    const { form } = state;
    this.checked.set(null);
    if (!this.prepare(form)) {
      return;
    }
    const body = this.body(form);
    delete body['links'];
    const grouped = body['audience'] === 'group';
    this.busy.set('check');
    const envelope = await this.call(METHOD_CHECK, body);
    this.busy.set(null);
    if (this.destroyed) {
      return;
    }
    if (!envelope.ok) {
      this.refused(form, envelope.error);
    } else if (isCheckAnswer(envelope.data)) {
      this.checked.set({ answer: envelope.data, grouped });
    } else {
      form.unmapped.set([
        { path: '', ...unreachable(new TypeError(`${METHOD_CHECK} answered no verdict`)) },
      ]);
    }
  }

  close(): void {
    this.navigation.leave();
  }

  protected labelOf(page: FormPage): string {
    return this.i18n.t(page.labelKey);
  }

  protected isOpen(page: string): boolean {
    return this.folded()[page] ?? true;
  }

  protected setOpen(page: string, open: boolean): void {
    this.folded.update((held) => ({ ...held, [page]: open }));
  }

  protected statusOf(verdict: MethodVerdict): PhxStatus {
    return STATUSES[verdict.answer.client];
  }

  protected clientLine(verdict: MethodVerdict): string {
    const { client } = verdict.answer;
    const answer = verdict.answer.answer ?? '';
    const word = client === 'unknown' && answer === '' ? METHOD_SILENT_VERDICT : client;
    return this.i18n.t(`${METHOD_CHECK_PREFIX}${word}`, { answer });
  }

  protected groupsLine(verdict: MethodVerdict): string {
    return this.i18n.t(`${METHOD_GROUPS_PREFIX}${verdict.answer.groups}`);
  }

  private async ask(kind: string): Promise<void> {
    const started = ++this.asked;
    this.fresh.set({ phase: 'pending' });
    const envelope = await this.call(METHOD_NEW, { kind });
    if (started !== this.asked) {
      return;
    }
    if (!envelope.ok) {
      this.fresh.set({ phase: 'failed', error: envelope.error });
    } else if (isFreshMethod(envelope.data)) {
      this.fresh.set({ phase: 'ready', method: envelope.data });
    } else {
      const error = unreachable(new TypeError(`${METHOD_NEW} answered no address for ${kind}`));
      this.fresh.set({ phase: 'failed', error });
    }
  }

  private forgetSecrets(form: KeelForm): void {
    for (const name of METHOD_SECRET_FIELDS) {
      form.group.controls[name]?.reset(null);
    }
  }

  private prepare(form: KeelForm): boolean {
    form.unmapped.set([]);
    for (const field of form.fields) {
      field.control.updateValueAndValidity();
    }
    markAllTouched(form);
    if (form.group.invalid) {
      this.reveal(form);
      return false;
    }
    return true;
  }

  private body(form: KeelForm): Record<string, unknown> {
    const body = bodyOf(form);
    for (const name of METHOD_SECRET_FIELDS) {
      if (isEmptyValue(body[name])) {
        delete body[name];
      }
    }
    if (!this.clientChanged()) {
      delete body['links'];
    }
    const fresh = this.fresh();
    if (form.mode === 'create' && fresh.phase === 'ready') {
      body['id'] = fresh.method.id;
    }
    if (form.mode === 'edit') {
      const values = form.group.getRawValue();
      for (const name of METHOD_ALWAYS_UPDATED) {
        body[name] = values[name];
      }
    }
    return body;
  }

  private refused(form: KeelForm, error: CallError): void {
    applyCallError(form, error);
    const kind = form.field('kind');
    if (form.mode === 'create' && kind !== undefined) {
      const hidden = findingsOf(kind.control).map((finding) => ({ ...finding, path: '' }));
      form.unmapped.update((held) => [...held, ...hidden]);
    }
    this.reveal(form);
  }

  private reveal(form: KeelForm): void {
    const failed: FormField[] = [];
    for (const page of form.visiblePages()) {
      const fields = page.fields.filter((field) => field.visible() && field.control.invalid);
      if (fields.length > 0) {
        this.setOpen(page.id, true);
        failed.push(...fields);
      }
    }
    const first = failed[0];
    if (first === undefined) {
      return;
    }
    afterNextRender(
      () => {
        this.element.nativeElement
          .querySelector(`keel-field[data-field="${first.name}"]`)
          ?.querySelector<HTMLElement>('input, textarea, [role="combobox"]')
          ?.focus();
      },
      { injector: this.injector },
    );
  }

  private call(func: string, params: unknown, options: CallOptions = {}): Promise<Envelope> {
    return firstValueFrom(this.context.client.call(func, params, options)).catch(
      (error: unknown): Envelope => ({ ok: false, error: failureOf(error) }),
    );
  }

  private descriptor(): Promise<Descriptor> {
    const given = this.context.descriptor;
    return given === undefined ? this.descriptors.get(this.func) : Promise.resolve(given);
  }

  private async read(id: unknown): Promise<StoredMethod> {
    const envelope = await this.call(METHOD_GET, { id });
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    if (!isStoredMethod(envelope.data)) {
      throw new TypeError(`${METHOD_GET} answered no method`);
    }
    return envelope.data;
  }

  private drop(): void {
    const state = this.held();
    if (state.phase === 'ready') {
      state.form.destroy();
    }
  }
}

function failureOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}
