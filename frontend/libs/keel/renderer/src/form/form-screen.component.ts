import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  booleanAttribute,
  computed,
  effect,
  inject,
  input,
  output,
  untracked,
} from '@angular/core';
import { KeelBoot, KeelClient, KeelI18n, isTaskRef } from '@globalart/keel/client';
import {
  KeelFormComponent,
  injectKeelWidgets,
  noticeOf,
  tellNotice,
  type Saved,
} from '@globalart/keel/forms';
import type { Descriptor } from '@globalart/keel/meta';
import {
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxPanelComponent,
  PhxToastService,
  type PhxFormSheetCanClose,
} from '@globalart/phoenix-ui';
import { RETRY_KEY, describeError } from '../messages';
import { KeelTasks } from '../tasks/follow';
import { formLoader } from './loader';

@Component({
  selector: 'keel-form-screen',
  imports: [KeelFormComponent, PhxPanelComponent, PhxLoaderComponent, PhxErrorComponent],
  template: `
    @switch (state().phase) {
      @case ('loading') {
        <phx-panel
          ><div class="loading"><phx-loader [size]="24" /></div
        ></phx-panel>
      }
      @case ('failed') {
        <phx-panel>
          <phx-error [text]="message()" [retryLabel]="retryLabel()" (retry)="reload()" />
        </phx-panel>
      }
      @case ('ready') {
        <keel-form
          [form]="form()"
          [closable]="closable()"
          [canClose]="canClose()"
          (closed)="closed.emit()"
          (submitted)="submitted($event)"
        />
      }
    }
  `,
  styles: `
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
  `,
  host: {
    '[attr.data-form-screen]': 'descriptor().name',
    '[attr.data-phase]': 'state().phase',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelFormScreenComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly params = input<Record<string, unknown>>({});
  readonly closable = input(true, { transform: booleanAttribute });
  readonly canClose = input<PhxFormSheetCanClose | null>(null);

  readonly saved = output<Saved>();
  readonly closed = output<void>();

  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly tasks = inject(KeelTasks);
  private readonly toasts = inject(PhxToastService);
  private readonly widgets = injectKeelWidgets();
  private readonly loader = formLoader(() => ({
    client: this.client,
    principal: this.boot.principal(),
    widgets: this.widgets,
  }));

  readonly state = this.loader.state;

  protected readonly form = computed(() => {
    const state = this.state();
    if (state.phase !== 'ready') {
      throw new TypeError(`the form of ${this.descriptor().name} is not ready`);
    }
    return state.form;
  });
  protected readonly message = computed(() => {
    const state = this.state();
    return state.phase === 'failed' ? describeError(this.i18n, state.error) : null;
  });
  protected readonly retryLabel = computed(() => this.i18n.t(RETRY_KEY));

  constructor() {
    effect(() => {
      const descriptor = this.descriptor();
      const params = this.params();
      untracked(() => this.loader.reload(descriptor, params));
    });
    inject(DestroyRef).onDestroy(() => this.loader.drop());
  }

  reload(): void {
    this.loader.reload(this.descriptor(), this.params());
  }

  unsaved(): boolean {
    const state = this.state();
    return state.phase === 'ready' && state.form.group.dirty;
  }

  async submitted(envelope: Saved): Promise<void> {
    if (!isTaskRef(envelope.data)) {
      this.form().group.markAsPristine();
      this.saved.emit(envelope);
      return;
    }
    const form = this.form();
    const title = this.i18n.t(form.title);
    const outcome = await this.tasks.follow(envelope.data, { title });
    if (outcome?.ok) {
      form.group.markAsPristine();
      tellNotice(this.toasts, this.i18n, noticeOf(form.descriptor, outcome.data));
      this.saved.emit(outcome);
    }
  }
}
