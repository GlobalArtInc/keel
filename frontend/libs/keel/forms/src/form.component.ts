import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  Injector,
  afterNextRender,
  booleanAttribute,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { KeelI18n, isTaskRef } from '@globalart/keel/client';
import {
  PhxButtonComponent,
  PhxFormFooterComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxToastService,
  type PhxFormSheetCanClose,
} from '@globalart/phoenix-ui';
import { KeelFindingsComponent } from './findings.component';
import type { FormField, FormPage, KeelForm } from './model';
import { noticeOf, tellNotice } from './notice';
import { isIconName } from './options';
import { onceOf, type OnceRow } from './once';
import { KeelOnceComponent } from './once.component';
import { KeelPageComponent } from './page.component';
import type { Saved } from './submit';

export const SAVE_KEY = 'keel.action.save';
export const CANCEL_KEY = 'phx.cancel';

const FOCUSABLE = [
  'input:not([type="hidden"]):not([disabled])',
  'textarea:not([disabled])',
  'select:not([disabled])',
  '[role="combobox"]',
  '[role="spinbutton"]',
  '[role="slider"]',
  '[role="switch"]',
  '[role="textbox"]',
  'button:not([disabled])',
].join(', ');

@Component({
  selector: 'keel-form',
  imports: [
    PhxFormSheetComponent,
    PhxFormSectionComponent,
    PhxFormFooterComponent,
    PhxButtonComponent,
    KeelFindingsComponent,
    KeelPageComponent,
    KeelOnceComponent,
  ],
  template: `
    <phx-form-sheet
      #sheet
      [title]="title()"
      [closable]="closable()"
      [canClose]="canClose()"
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
      @if (form().pages.length === 1) {
        @for (page of form().visiblePages(); track page.id) {
          <keel-page [page]="page" />
        }
      } @else {
        @for (page of form().visiblePages(); track page.id) {
          <phx-form-section
            [title]="labelOf(page)"
            [open]="isOpen(page)"
            (openChange)="setOpen(page, $event)"
          >
            @if (hintOf(page); as hint) {
              <span phxSectionExtra class="hint">{{ hint }}</span>
            }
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
            [icon]="submitIcon()"
            [disabled]="form().pending() || form().uploading()"
            (click)="submit()"
          >
            {{ saveLabel() }}
          </button>
          @if (closable()) {
            <button
              phxButton
              type="button"
              class="cancel"
              [disabled]="form().pending()"
              (click)="sheet.requestClose()"
            >
              {{ cancelLabel() }}
            </button>
          }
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
    .hint {
      font: var(--phx-text-14);
      font-weight: 400;
      color: var(--phx-ink-muted);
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
  readonly canClose = input<PhxFormSheetCanClose | null>(null);

  readonly closed = output<void>();
  readonly submitted = output<Saved>();

  protected readonly folded = signal<Readonly<Record<string, boolean>>>({});
  protected readonly once = signal<readonly OnceRow[]>([]);

  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);

  protected readonly title = computed(() => this.i18n.t(this.form().title));
  protected readonly saveLabel = computed(() =>
    this.i18n.t(this.form().descriptor.ui?.submit ?? SAVE_KEY),
  );
  protected readonly cancelLabel = computed(() => this.i18n.t(CANCEL_KEY));
  protected readonly submitIcon = computed(() => {
    const icon = this.form().descriptor.ui?.submit_icon;
    return isIconName(icon) ? icon : null;
  });
  protected readonly submittable = computed(() => this.form().client !== null);
  private readonly labels = computed(
    () => new Map(this.form().pages.map((page) => [page.id, this.i18n.t(page.labelKey)])),
  );

  constructor() {
    effect(() => {
      this.form();
      this.once.set([]);
      this.folded.set({});
    });
  }

  showsOnce(): boolean {
    return this.once().length > 0;
  }

  async submit(): Promise<void> {
    const form = this.form();
    if (form.client === null || form.pending() || form.uploading()) {
      return;
    }
    const envelope = await form.submit();
    if (envelope === null || !envelope.ok) {
      this.reveal(form);
      return;
    }
    this.once.set(onceOf(form.descriptor, envelope.data));
    if (!isTaskRef(envelope.data)) {
      tellNotice(this.toasts, this.i18n, noticeOf(form.descriptor, envelope.data));
    }
    this.submitted.emit(envelope);
  }

  protected labelOf(page: FormPage): string {
    return this.labels().get(page.id) ?? page.labelKey;
  }

  protected hintOf(page: FormPage): string | null {
    const key = page.hintKey;
    return page.hint() ?? (key === null ? null : this.i18n.t(key));
  }

  protected isOpen(page: FormPage): boolean {
    return this.folded()[page.id] ?? true;
  }

  protected setOpen(page: FormPage, open: boolean): void {
    this.folded.update((held) => ({ ...held, [page.id]: open }));
  }

  private reveal(form: KeelForm): void {
    const failed: FormField[] = [];
    for (const page of form.visiblePages()) {
      const fields = page.fields.filter((field) => field.visible() && field.control.invalid);
      if (fields.length > 0) {
        this.setOpen(page, true);
        failed.push(...fields);
      }
    }
    const first = failed[0];
    if (first === undefined) {
      return;
    }
    afterNextRender(
      () => {
        const target = this.element.nativeElement
          .querySelector(`keel-field[data-field="${CSS.escape(failingOf(first).name)}"]`)
          ?.querySelector<HTMLElement>(FOCUSABLE);
        target?.focus();
      },
      { injector: this.injector },
    );
  }
}

function failingOf(field: FormField): FormField {
  const part = field.parts.find((entry) => entry.control.invalid);
  return part === undefined ? field : failingOf(part);
}
