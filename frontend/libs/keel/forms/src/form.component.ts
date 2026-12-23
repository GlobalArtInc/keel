import {
  ChangeDetectionStrategy,
  Component,
  booleanAttribute,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxButtonComponent,
  PhxFormFooterComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxTabComponent,
  PhxTabGroupComponent,
} from '@globalart/phoenix-ui';
import { KeelFindingsComponent } from './findings.component';
import type { FormPage, KeelForm } from './model';
import { onceOf, type OnceRow } from './once';
import { KeelOnceComponent } from './once.component';
import { KeelPageComponent } from './page.component';
import type { Saved } from './submit';

export const SAVE_KEY = 'keel.action.save';

@Component({
  selector: 'keel-form',
  imports: [
    PhxFormSheetComponent,
    PhxFormSectionComponent,
    PhxFormFooterComponent,
    PhxButtonComponent,
    PhxTabGroupComponent,
    PhxTabComponent,
    KeelFindingsComponent,
    KeelPageComponent,
    KeelOnceComponent,
  ],
  template: `
    <phx-form-sheet
      [title]="title()"
      [closable]="closable()"
      [loading]="form().pending()"
      (closed)="closed.emit()"
      (submitted)="submit()"
    >
      @if (form().unmapped().length) {
        <keel-findings class="banner" [findings]="form().unmapped()" />
      }
      @if (once().length) {
        <keel-once class="once" [rows]="once()" />
      }
      @if (form().layout() === 'tabs') {
        <phx-tab-group [label]="title()" [(selectedIndex)]="selected">
          @for (page of form().visiblePages(); track page.id) {
            <phx-tab [label]="labelOf(page)">
              <keel-page [page]="page" />
            </phx-tab>
          }
        </phx-tab-group>
      } @else if (form().pages.length === 1) {
        @for (page of form().visiblePages(); track page.id) {
          <keel-page [page]="page" />
        }
      } @else {
        @for (page of form().visiblePages(); track page.id) {
          <phx-form-section [title]="labelOf(page)">
            <keel-page [page]="page" />
          </phx-form-section>
        }
      }
      @if (submittable()) {
        <phx-form-footer>
          <button
            phxButton="primary"
            type="button"
            class="save"
            [loading]="form().pending()"
            [disabled]="form().pending() || form().uploading()"
            (click)="submit()"
          >
            {{ saveLabel() }}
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
    phx-form-sheet {
      flex: 1 1 auto;
      min-height: 0;
    }
    .banner,
    .once {
      margin-bottom: var(--phx-form-row-gap, 28px);
    }
    phx-tab keel-page {
      padding-top: 16px;
    }
  `,
  host: {
    '[attr.data-form]': 'form().name',
    '[attr.data-mode]': 'form().mode',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelFormComponent {
  readonly form = input.required<KeelForm>();
  readonly closable = input(true, { transform: booleanAttribute });

  readonly closed = output<void>();
  readonly submitted = output<Saved>();

  protected readonly selected = signal(0);
  protected readonly once = signal<readonly OnceRow[]>([]);

  private readonly i18n = inject(KeelI18n);

  protected readonly title = computed(() => this.i18n.t(this.form().title));
  protected readonly saveLabel = computed(() => this.i18n.t(SAVE_KEY));
  protected readonly submittable = computed(() => this.form().client !== null);
  private readonly labels = computed(
    () => new Map(this.form().pages.map((page) => [page.id, this.i18n.t(page.labelKey)])),
  );

  constructor() {
    effect(() => {
      const last = this.form().visiblePages().length - 1;
      if (this.selected() > last) {
        this.selected.set(Math.max(0, last));
      }
    });
    effect(() => {
      this.form();
      this.once.set([]);
    });
  }

  async submit(): Promise<void> {
    const form = this.form();
    if (form.client === null || form.pending() || form.uploading()) {
      return;
    }
    const envelope = await form.submit();
    if (envelope === null || !envelope.ok) {
      return;
    }
    this.once.set(onceOf(form.descriptor, envelope.data));
    this.submitted.emit(envelope);
  }

  protected labelOf(page: FormPage): string {
    return this.labels().get(page.id) ?? page.labelKey;
  }
}
