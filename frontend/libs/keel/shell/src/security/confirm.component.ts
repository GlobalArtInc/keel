import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import {
  FormControl,
  FormGroup,
  ReactiveFormsModule,
  Validators,
  type ValidatorFn,
} from '@angular/forms';
import { KeelBoot, KeelI18n, type OwnerProof } from '@globalart/keel/client';
import { isObject, rootOf } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import { describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxFormButtonsComponent,
  PhxInputComponent,
  PhxModalRef,
  PhxPasswordComponent,
} from '@globalart/phoenix-ui';
import { RESET_FAILED_KEY } from '../login/reset.component';
import { CODE_FIELD } from './code';
import { CODE_LABEL_KEY } from './totp';
import { SECURITY_PASSKEY_NAME_KEY } from './ways';

export const CURRENT_LABEL_KEY = 'auth.password.current';
export const CURRENT_FIELD = 'current';
export const NAME_FIELD = 'name';
export const NAME_LIMIT = 60;

const WRITTEN = [Validators.required, Validators.pattern(/\S/)];
const FIELD_OF_KEY: Readonly<Record<string, ConfirmField>> = {
  'auth.error.credentials': CURRENT_FIELD,
  'auth.error.code': CODE_FIELD,
};

export type ConfirmField = typeof CURRENT_FIELD | typeof CODE_FIELD | typeof NAME_FIELD;

export type ConfirmOutcome =
  { state: 'done' } | { state: 'cancelled' } | { state: 'refused'; error: CallError };

export interface ConfirmAnswer {
  proof: OwnerProof;
  name: string;
}

export interface ConfirmStep {
  signal: AbortSignal;
  accepted(): void;
}

export type ConfirmRun = (answer: ConfirmAnswer, step: ConfirmStep) => Promise<ConfirmOutcome>;

export interface ConfirmRequest {
  label: string;
  suggested: string | null;
  run: ConfirmRun;
}

export interface ConfirmRefusal {
  field: ConfirmField | null;
  text: string;
}

export type ConfirmForm = FormGroup<{
  name: FormControl<string>;
  current: FormControl<string>;
  code: FormControl<string>;
}>;

export function refusedWith(key: string): ConfirmOutcome {
  return { state: 'refused', error: { code: 'unavailable', key } };
}

function isRequest(value: unknown): value is ConfirmRequest {
  return (
    isObject(value) && typeof value['label'] === 'string' && typeof value['run'] === 'function'
  );
}

function requestOf(data: unknown): ConfirmRequest {
  if (!isRequest(data)) {
    throw new TypeError('the confirmation modal was opened without its request');
  }
  return data;
}

function isField(value: string): value is ConfirmField {
  return value === CURRENT_FIELD || value === CODE_FIELD || value === NAME_FIELD;
}

function control(value: string, rules: ValidatorFn[]): FormControl<string> {
  return new FormControl(value, { nonNullable: true, validators: rules });
}

@Component({
  selector: 'keel-owner-confirm',
  imports: [
    ReactiveFormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxFormButtonsComponent,
    PhxInputComponent,
    PhxPasswordComponent,
  ],
  template: `
    <form class="form" novalidate [formGroup]="form" (ngSubmit)="submit()">
      @if (errorOf(null); as message) {
        <phx-banner status="danger" role="alert">{{ message }}</phx-banner>
      }
      @if (named) {
        <phx-input
          formControlName="name"
          width="full"
          autocomplete="off"
          [maxlength]="nameLimit"
          [label]="nameLabel()"
          [error]="errorOf('name')"
        />
      }
      <phx-password
        formControlName="current"
        width="full"
        [label]="currentLabel()"
        [error]="errorOf('current')"
      />
      @if (coded) {
        <phx-input
          formControlName="code"
          width="full"
          autocomplete="one-time-code"
          inputmode="numeric"
          [label]="codeLabel()"
          [error]="errorOf('code')"
        />
      }
      <phx-form-buttons align="end">
        <button
          phxButton="primary"
          type="submit"
          class="confirm"
          [loading]="busy()"
          [disabled]="busy()"
        >
          {{ request.label }}
        </button>
      </phx-form-buttons>
    </form>
  `,
  styles: `
    :host {
      display: block;
    }
    .form {
      display: flex;
      flex-direction: column;
      gap: 16px;
      padding-top: 8px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelOwnerConfirmComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly ref = inject(PhxModalRef);
  private readonly working = signal(false);
  private readonly refusal = signal<ConfirmRefusal | null>(null);
  private readonly closing = new AbortController();

  protected readonly request = requestOf(this.ref.data);
  protected readonly named = this.request.suggested !== null;
  protected readonly coded = inject(KeelBoot).principal()?.totp === true;
  protected readonly nameLimit = NAME_LIMIT;

  readonly form: ConfirmForm = new FormGroup({
    name: control(this.request.suggested ?? '', this.named ? WRITTEN : []),
    current: control('', [Validators.required]),
    code: control('', this.coded ? WRITTEN : []),
  });
  readonly busy = this.working.asReadonly();

  protected readonly nameLabel = computed(() => this.i18n.t(SECURITY_PASSKEY_NAME_KEY));
  protected readonly currentLabel = computed(() => this.i18n.t(CURRENT_LABEL_KEY));
  protected readonly codeLabel = computed(() => this.i18n.t(CODE_LABEL_KEY));

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      this.closing.abort();
      this.form.reset();
    });
  }

  async submit(): Promise<void> {
    this.form.markAllAsTouched();
    if (this.busy() || this.form.invalid) {
      return;
    }
    this.working.set(true);
    this.refusal.set(null);
    try {
      const outcome = await this.request.run(this.answer(), {
        signal: this.closing.signal,
        accepted: () => this.form.controls.code.reset(),
      });
      if (outcome.state === 'refused') {
        this.refuse(outcome.error);
      } else {
        this.ref.close(outcome.state === 'done');
      }
    } catch {
      this.refusal.set({ field: null, text: this.i18n.t(RESET_FAILED_KEY) });
    } finally {
      this.working.set(false);
    }
  }

  protected errorOf(field: ConfirmField | null): string | null {
    const refusal = this.refusal();
    return refusal !== null && refusal.field === field ? refusal.text : null;
  }

  private answer(): ConfirmAnswer {
    const { name, current, code } = this.form.getRawValue();
    return {
      proof: { current, ...(this.coded ? { code: code.trim() } : {}) },
      name: name.trim(),
    };
  }

  private refuse(error: CallError): void {
    const own = (error.fields ?? []).find((entry) => isField(rootOf(entry.path)));
    const root = own === undefined ? null : rootOf(own.path);
    const field = root !== null && isField(root) ? root : (FIELD_OF_KEY[error.key] ?? null);
    this.refusal.set({
      field: this.shows(field) ? field : null,
      text:
        typeof own?.key === 'string'
          ? this.i18n.t(own.key, own.params ?? error.params)
          : describeError(this.i18n, error),
    });
  }

  private shows(field: ConfirmField | null): boolean {
    return (
      field === CURRENT_FIELD ||
      (field === CODE_FIELD && this.coded) ||
      (field === NAME_FIELD && this.named)
    );
  }
}
