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
  type Signal,
} from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import { KeelFindingsComponent, newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import {
  DONE_KEY,
  KEEL_WORKSPACE,
  KeelNavigation,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxConfirmService,
  PhxFieldErrorComponent,
  PhxFormRowComponent,
  PhxFormSheetComponent,
  PhxInputComponent,
  PhxPasswordComponent,
  PhxSwitcherComponent,
  PhxToastService,
  type PhxSwitcherOption,
} from '@globalart/phoenix-ui';
import { map, merge } from 'rxjs';
import {
  NO_REFUSAL,
  ask,
  callErrorOf,
  placedTexts,
  refusalOf,
  revealRefusal,
  type Refusal,
} from '../cluster-connect/connect';
import { EDIT_KEYS } from '../cluster-edit/edit';
import { KubePendingComponent } from '../shared/pending.component';
import { KubeChartFluxComponent } from './flux-repositories.component';
import {
  CREATE_PLACES,
  EDIT_PLACES,
  REPOSITORY_CREATE,
  REPOSITORY_EDIT,
  REPOSITORY_GET,
  REPOSITORY_KEYS,
  REPOSITORY_LIST,
  hostOf,
  type FluxRepository,
  type RepositoryKind,
  type RepositoryPlace,
  type StoredRepository,
} from './repository';

let repositoryForms = 0;

function textControl(): FormControl<string> {
  return new FormControl('', { nonNullable: true });
}

function watched<T>(control: FormControl<T>): Signal<T> {
  return toSignal(control.valueChanges, { initialValue: control.value });
}

@Component({
  selector: 'keel-kube-chart-repository',
  imports: [
    ReactiveFormsModule,
    KeelFindingsComponent,
    KubeChartFluxComponent,
    KubePendingComponent,
    PhxButtonComponent,
    PhxFieldErrorComponent,
    PhxFormRowComponent,
    PhxFormSheetComponent,
    PhxInputComponent,
    PhxPasswordComponent,
    PhxSwitcherComponent,
  ],
  template: `
    @if (!editing || stored()) {
      <phx-form-sheet
        #sheet
        [title]="t(editing ? keys.editTitle : keys.addTitle)"
        [closable]="true"
        [loading]="saving()"
        [canClose]="canClose"
        (closed)="leave()"
        (submitted)="save()"
      >
        <div class="sheet">
          @if (refusal().general.length) {
            <keel-findings class="general" [findings]="refusal().general" />
          }

          <div class="rows">
            @if (!editing) {
              <phx-form-row [label]="t(keys.type)" data-field="kind">
                <div class="cell">
                  <div>
                    <phx-switcher [formControl]="kind" [options]="kinds()" />
                  </div>
                  @if (errors().kind; as error) {
                    <phx-field-error [text]="error" />
                  }
                  <p class="help">{{ t(keys.typeHint) }}</p>
                </div>
              </phx-form-row>
            }
            <phx-form-row [label]="t(keys.name)" required data-field="name">
              <div class="cell">
                <phx-input
                  [formControl]="name"
                  required
                  autocomplete="off"
                  [error]="errors().name ?? null"
                  width="full"
                />
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.address)" required data-field="url">
              <div class="cell">
                <phx-input
                  [formControl]="url"
                  required
                  autocomplete="off"
                  spellcheck="false"
                  [error]="errors().url ?? null"
                  width="full"
                />
                <p class="help">{{ t(kindValue() === 'oci' ? keys.ociHint : keys.indexHint) }}</p>
              </div>
            </phx-form-row>
            <phx-form-row [label]="t(keys.credentials)" data-field="credentials">
              <div class="cell">
                <div class="pair">
                  <div data-field="login">
                    <label class="hidden" [for]="loginId">{{ t(keys.login) }}</label>
                    <phx-input
                      [id]="loginId"
                      [formControl]="login"
                      autocomplete="off"
                      spellcheck="false"
                      [error]="errors().login ?? null"
                      width="full"
                    />
                  </div>
                  <div data-field="password">
                    <label class="hidden" [for]="passwordId">{{ t(keys.password) }}</label>
                    <phx-password
                      [id]="passwordId"
                      [formControl]="password"
                      autocomplete="new-password"
                      [error]="errors().password ?? null"
                      width="full"
                    />
                  </div>
                </div>
                <p class="help">{{ t(editing ? keys.keepHint : keys.credentialsHint) }}</p>
                @if (hostMoved()) {
                  <p class="help moved">{{ t(keys.hostHint) }}</p>
                }
                @if (retype()) {
                  <p class="help retype" role="status">{{ t(keys.retypeHint) }}</p>
                }
              </div>
            </phx-form-row>
          </div>

          <div class="buttons actions">
            <button
              phxButton
              type="button"
              class="cancel"
              [disabled]="saving()"
              (click)="sheet.requestClose()"
            >
              {{ t(keys.cancel) }}
            </button>
            <button
              phxButton="primary"
              type="button"
              class="save"
              [loading]="saving()"
              [disabled]="!savable()"
              (click)="save()"
            >
              {{ t(editing ? keys.save : keys.add) }}
            </button>
          </div>

          @if (!editing && cluster !== '') {
            <keel-kube-chart-flux [cluster]="cluster" (picked)="fill($event)" />
          }
        </div>
      </phx-form-sheet>
    } @else {
      <keel-kube-pending [failure]="failure()" (retried)="load()" />
    }
  `,
  styleUrls: ['../shared/form.css'],
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      overflow-y: auto;
    }
    phx-form-sheet {
      flex: 0 0 auto;
      max-height: none;
    }
    .sheet {
      display: flex;
      flex-direction: column;
      gap: 20px;
      max-width: 880px;
    }
    .rows {
      display: flex;
      flex-direction: column;
      gap: 16px;
    }
    .pair {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 8px;
    }
    .pair > div {
      min-width: 0;
    }
    .actions {
      justify-content: flex-end;
    }
    .hidden {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
    }
    @media (max-width: 640px) {
      .pair {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  host: {
    '[attr.data-view]': 'view',
    '(window:beforeunload)': 'holdUnload($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartRepositoryComponent {
  readonly kind = new FormControl<RepositoryKind>('index', { nonNullable: true });
  readonly name = textControl();
  readonly url = textControl();
  readonly login = textControl();
  readonly password = textControl();

  private readonly viewContext = injectKeelViewContext();
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly id = String(this.viewContext.params['id'] ?? '');

  protected readonly keys = REPOSITORY_KEYS;
  protected readonly editing = this.id !== '';
  protected readonly view = this.editing ? REPOSITORY_EDIT : REPOSITORY_CREATE;
  protected readonly cluster = String(this.viewContext.params['cluster'] ?? '');
  private readonly instance = ++repositoryForms;
  protected readonly loginId = `keel-kube-chart-login-${this.instance}`;
  protected readonly passwordId = `keel-kube-chart-password-${this.instance}`;

  protected readonly kindValue = watched(this.kind);
  private readonly heldName = watched(this.name);
  private readonly heldUrl = watched(this.url);
  private readonly heldLogin = watched(this.login);
  private readonly hasPassword = toSignal(
    this.password.valueChanges.pipe(map((value) => value !== '')),
    { initialValue: false },
  );

  readonly stored = signal<StoredRepository | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly refusal = signal<Refusal<RepositoryPlace>>(NO_REFUSAL);
  readonly saving = signal(false);
  readonly retype = signal(false);

  private saved = false;
  private gone = false;
  private idempotencyKey: string | null = null;

  protected readonly kinds = computed<PhxSwitcherOption<RepositoryKind>[]>(() => [
    { value: 'index', label: this.t(REPOSITORY_KEYS.index) },
    { value: 'oci', label: this.t(REPOSITORY_KEYS.oci) },
  ]);
  protected readonly hostMoved = computed(() => {
    const stored = this.stored();
    return (
      stored !== null &&
      !!stored.login &&
      this.heldLogin().trim() !== '' &&
      hostOf(this.heldUrl()) !== hostOf(stored.url)
    );
  });
  protected readonly passwordNeeded = computed(
    () => this.hostMoved() || (this.retype() && this.heldLogin().trim() !== ''),
  );
  protected readonly savable = computed(
    () =>
      !this.saving() &&
      this.heldName().trim() !== '' &&
      this.heldUrl().trim() !== '' &&
      (!this.passwordNeeded() || this.hasPassword()),
  );
  protected readonly errors = computed<Partial<Record<RepositoryPlace, string>>>(() =>
    placedTexts(this.refusal().placed, CREATE_PLACES, (key, params) => this.t(key, params)),
  );

  readonly canClose = (): boolean | Promise<boolean> =>
    !this.unsaved() ||
    this.confirms.confirm({
      title: this.t(EDIT_KEYS.leaveTitle),
      text: this.t(EDIT_KEYS.leaveText),
      confirmLabel: this.t(EDIT_KEYS.leaveConfirm),
      cancelLabel: this.t(EDIT_KEYS.leaveStay),
      destructive: true,
    });

  constructor() {
    merge(
      this.kind.valueChanges,
      this.name.valueChanges,
      this.url.valueChanges,
      this.login.valueChanges,
      this.password.valueChanges,
    )
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refusal.set(NO_REFUSAL));
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.password.setValue('');
    });
    if (this.editing) {
      this.load();
    }
  }

  unsaved(): boolean {
    if (this.saved) {
      return false;
    }
    if (this.password.value !== '') {
      return true;
    }
    const stored = this.stored();
    if (this.editing) {
      return (
        stored !== null &&
        (this.name.value !== stored.name ||
          this.url.value !== stored.url ||
          this.login.value !== (stored.login ?? ''))
      );
    }
    return [this.name, this.url, this.login].some((control) => control.value !== '');
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  load(): void {
    this.failure.set(null);
    ask<StoredRepository>(this.client, REPOSITORY_GET, { id: this.id }).then(
      (repository) => {
        if (this.gone) {
          return;
        }
        this.kind.setValue(repository.kind);
        this.name.setValue(repository.name);
        this.url.setValue(repository.url);
        this.login.setValue(repository.login ?? '');
        this.stored.set(repository);
      },
      (error: unknown) => this.failure.set(callErrorOf(error)),
    );
  }

  fill(source: FluxRepository): void {
    const oci = source.kind === 'oci';
    this.password.setValue('');
    this.login.setValue('');
    this.retype.set(false);
    this.kind.setValue(source.kind);
    this.name.setValue(oci ? '' : source.name);
    this.url.setValue(oci ? `${source.url.replace(/\/+$/, '')}/` : source.url);
    this.focus(oci ? 'url' : 'name');
  }

  async save(): Promise<void> {
    if (!this.savable()) {
      return;
    }
    this.saving.set(true);
    this.refusal.set(NO_REFUSAL);
    const params = this.sentParams();
    const typed = this.password.value !== '';
    this.password.setValue('');
    try {
      this.idempotencyKey ??= newIdempotencyKey();
      await ask(this.client, this.view, params, { idempotencyKey: this.idempotencyKey });
      this.idempotencyKey = null;
      this.done();
    } catch (error: unknown) {
      if (!this.gone) {
        this.retype.update((held) => held || typed);
        this.refuse(
          refusalOf<RepositoryPlace>(
            callErrorOf(error),
            this.editing ? EDIT_PLACES : CREATE_PLACES,
          ),
        );
      }
    } finally {
      this.saving.set(false);
    }
  }

  leave(): void {
    this.password.setValue('');
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.screen({
        screen: REPOSITORY_LIST,
        params: this.cluster === '' ? {} : { cluster: this.cluster },
      });
      return;
    }
    this.navigation.leave();
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  private sentParams(): Record<string, unknown> {
    const name = this.name.value;
    const url = this.url.value.trim();
    const login = this.login.value;
    const password = this.password.value;
    const secret = password === '' ? {} : { password };
    if (this.editing) {
      return { id: this.id, name, url, login, ...secret };
    }
    return { name, kind: this.kind.value, url, ...(login === '' ? {} : { login }), ...secret };
  }

  private done(): void {
    this.saved = true;
    const title =
      this.viewContext.descriptor?.ui?.title ??
      (this.editing ? REPOSITORY_KEYS.editTitle : REPOSITORY_KEYS.addTitle);
    this.toasts.success(this.t(DONE_KEY, { action: this.t(title) }));
    if (!this.gone) {
      this.leave();
    }
  }

  private refuse(refusal: Refusal<RepositoryPlace>): void {
    this.refusal.set(refusal);
    this.focus(CREATE_PLACES.find((place) => refusal.placed[place] !== undefined));
  }

  private focus(field: RepositoryPlace | undefined): void {
    afterNextRender(() => revealRefusal(this.element.nativeElement, field), {
      injector: this.injector,
    });
  }
}
