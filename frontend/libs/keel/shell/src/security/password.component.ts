import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import {
  KeelFindingsComponent,
  KeelPageComponent,
  SAVE_KEY,
  buildForm,
  injectKeelWidgets,
  unreachable,
  type KeelForm,
} from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';
import { DONE_KEY, RETRY_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxErrorComponent,
  PhxFormButtonsComponent,
  PhxLoaderComponent,
  PhxModalRef,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { PASSWORD_SET, ownPasswordDescriptor } from './totp';

export type PasswordState =
  { phase: 'loading' } | { phase: 'ready'; form: KeelForm } | { phase: 'failed'; error: CallError };

@Component({
  selector: 'keel-password-change',
  imports: [
    PhxLoaderComponent,
    PhxErrorComponent,
    PhxButtonComponent,
    PhxFormButtonsComponent,
    KeelFindingsComponent,
    KeelPageComponent,
  ],
  template: `
    @switch (password().phase) {
      @case ('loading') {
        <div class="loading"><phx-loader [size]="24" /></div>
      }
      @case ('failed') {
        <phx-error [text]="message()" [retryLabel]="retryLabel()" (retry)="load()" />
      }
      @case ('ready') {
        <form class="form" novalidate (submit)="save($event)">
          @if (form().unmapped().length) {
            <keel-findings [findings]="form().unmapped()" />
          }
          @for (page of form().visiblePages(); track page.id) {
            <keel-page [page]="page" />
          }
          <phx-form-buttons align="end">
            <button
              phxButton="primary"
              type="submit"
              class="save"
              [loading]="form().pending()"
              [disabled]="form().pending()"
            >
              {{ saveLabel() }}
            </button>
          </phx-form-buttons>
        </form>
      }
    }
  `,
  styles: `
    :host {
      display: block;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .form {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
    }
  `,
  host: {
    '[attr.data-password]': 'password().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelPasswordChangeComponent {
  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly toasts = inject(PhxToastService);
  private readonly ref = inject(PhxModalRef);
  private readonly widgets = injectKeelWidgets();
  private readonly held = signal<PasswordState>({ phase: 'loading' });
  private sequence = 0;

  readonly password = this.held.asReadonly();

  protected readonly form = computed(() => {
    const state = this.held();
    if (state.phase !== 'ready') {
      throw new TypeError('the password form is not ready');
    }
    return state.form;
  });
  protected readonly saveLabel = computed(() => this.i18n.t(SAVE_KEY));
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));
  protected readonly message = computed(() => {
    const state = this.held();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  });

  constructor() {
    this.load();
    inject(DestroyRef).onDestroy(() => {
      this.sequence += 1;
      this.drop();
    });
  }

  load(): void {
    const started = ++this.sequence;
    this.drop();
    this.held.set({ phase: 'loading' });
    this.descriptors.get(PASSWORD_SET).then(
      (descriptor) => {
        if (started !== this.sequence) {
          return;
        }
        const form = buildForm(ownPasswordDescriptor(descriptor), {
          mode: 'create',
          client: this.client,
          principal: this.boot.principal(),
          widgets: this.widgets,
        });
        this.held.set({ phase: 'ready', form });
      },
      (error: unknown) => {
        if (started === this.sequence) {
          this.held.set({
            phase: 'failed',
            error: error instanceof KeelCallError ? error.error : unreachable(error),
          });
        }
      },
    );
  }

  async save(event?: Event): Promise<void> {
    event?.preventDefault();
    const state = this.held();
    if (state.phase !== 'ready' || state.form.pending()) {
      return;
    }
    const envelope = await state.form.submit();
    if (envelope === null || !envelope.ok) {
      return;
    }
    this.toasts.success(this.i18n.t(DONE_KEY, { action: this.i18n.t(state.form.title) }));
    this.ref.close(true);
  }

  private drop(): void {
    const state = this.held();
    if (state.phase === 'ready') {
      state.form.destroy();
      state.form.group.reset();
    }
  }
}
