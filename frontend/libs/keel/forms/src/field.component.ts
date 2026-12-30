import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  afterNextRender,
  booleanAttribute,
  computed,
  effect,
  forwardRef,
  inject,
  input,
  signal,
  untracked,
  viewChild,
  type TemplateRef,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import {
  FormControl,
  ReactiveFormsModule,
  TouchedChangeEvent,
  ValueChangeEvent,
} from '@angular/forms';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { entityPrefix, lookup, type Choice, type FieldError } from '@globalart/keel/meta';
import {
  PHX_LABELS,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxDateFieldComponent,
  PhxDatetimeFieldComponent,
  PhxFieldErrorComponent,
  PhxFileFieldComponent,
  PhxFormRowComponent,
  PhxInputComponent,
  PhxKeyValueFieldComponent,
  PhxLoaderComponent,
  PhxListFieldComponent,
  PhxNumberFieldComponent,
  PhxPasswordComponent,
  PhxSelectComponent,
  PhxSliderComponent,
  PhxSwitcherComponent,
  PhxTagsFieldComponent,
  PhxTimeFieldComponent,
  PhxToggleComponent,
  PhxTransferListComponent,
  type PhxCellContext,
  type PhxColumn,
  type PhxDateValue,
  type PhxLabels,
  type PhxSelectOption,
  type PhxSwitcherOption,
  type PhxTransferItem,
} from '@globalart/phoenix-ui';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { listRowKey, type ListRow } from './list';
import { takesTyped, type ControlMapping, type ListColumn } from './mapping';
import {
  KeelMatrixComponent,
  type MatrixColumnLabel,
  type MatrixRowError,
} from './matrix.component';
import { splitFindings, submittedRows, type MatrixFindings } from './matrix';
import type { FormField } from './model';
import { splitObjectFindings } from './object';
import { toSelectOption } from './options';
import { KeelTypedFieldComponent } from './typed-field.component';
import { findingsOf } from './validators';

interface ControlState {
  value: unknown;
  disabled: boolean;
  shown: boolean;
  findings: FieldError[];
}

const ISO_DATE = /^(\d{4})-(\d{2})-(\d{2})$/;

const UTC_FRACTION = /\.000Z$/;

function utcInstant(value: string): string | null {
  const instant = new Date(value);
  return Number.isNaN(instant.getTime()) ? null : instant.toISOString().replace(UTC_FRACTION, 'Z');
}

const WIDE_COMPONENTS: readonly string[] = [
  'phx-list-field',
  'phx-key-value-field',
  'phx-transfer-list',
  'keel-matrix',
  'phx-code-editor',
  'phx-file-field',
  'keel-object',
];

export const UPLOAD_KEY = 'keel.form.upload';
export const UPLOADING_KEY = 'keel.form.uploading';
export const UPLOADED_KEY = 'keel.form.uploaded';
export const CUT_KEY = 'keel.form.cut';
export const CHOICES_KEY = 'keel.form.choices';

const DESCRIBED_HOSTS = 'phx-key-value-field, phx-transfer-list, keel-matrix';

const DESCRIBED_CONTROLS = [
  'input:not([type="hidden"]):not([type="button"]):not([type="submit"]):not([type="reset"])',
  'textarea',
  'select',
  '[role="combobox"]',
  '[role="listbox"]',
  '[role="textbox"]',
  '[role="spinbutton"]',
  '[role="slider"]',
  '[role="switch"]',
  '[role="checkbox"]',
  '[role="radiogroup"]',
].join(', ');

let helpSeq = 0;

const EMPTY_SUFFIX = '.empty';
const UNLIMITED_KEY = 'phx.unlimited';
const ACCOUNT_OPTIONS = 'keel.account.options';
const ACCOUNT_KIND_PREFIX = 'keel.account.kind.';

@Component({
  selector: 'keel-field',
  imports: [
    ReactiveFormsModule,
    NgTemplateOutlet,
    PhxFormRowComponent,
    PhxLoaderComponent,
    PhxButtonComponent,
    PhxFieldErrorComponent,
    PhxInputComponent,
    PhxPasswordComponent,
    PhxSelectComponent,
    PhxToggleComponent,
    PhxCheckboxComponent,
    PhxSwitcherComponent,
    PhxSliderComponent,
    PhxNumberFieldComponent,
    PhxDateFieldComponent,
    PhxDatetimeFieldComponent,
    PhxTimeFieldComponent,
    PhxFileFieldComponent,
    PhxListFieldComponent,
    PhxCodeEditorComponent,
    PhxTagsFieldComponent,
    PhxKeyValueFieldComponent,
    PhxTransferListComponent,
    KeelMatrixComponent,
    KeelTypedFieldComponent,
  ],
  template: `
    @if (inline()) {
      <div class="own" [attr.data-control]="field().name">
        <phx-checkbox
          [formControl]="control()"
          [label]="caption()"
          [required]="required()"
          [invalid]="invalid()"
        />
      </div>
      @if (error(); as error) {
        <phx-field-error class="under" [text]="error" />
      }
      @if (help(); as help) {
        <p class="help under" [id]="helpId">{{ help }}</p>
      }
    } @else if (component() === 'keel-object') {
      <div
        class="group"
        role="group"
        [attr.aria-labelledby]="alone() ? null : titleId"
        [attr.aria-label]="alone() ? label() : null"
        [attr.aria-describedby]="help() ? helpId : null"
      >
        @if (!alone()) {
          <div class="group__title" [id]="titleId">{{ label() }}</div>
        }
        @for (part of field().parts; track part.name) {
          @if (part.visible()) {
            <keel-field [field]="part" />
          }
        }
        @if (error(); as error) {
          <phx-field-error [text]="error" />
        }
        @if (help(); as help) {
          <p class="help" [id]="helpId">{{ help }}</p>
        }
      </div>
    } @else {
      <phx-form-row [label]="label()" [required]="required()">
        <div class="cell" [class.cell_help]="!!help() && !row()">
          <div
            class="cell__control"
            [class.cell__control_row]="row()"
            [attr.data-control]="row() ? null : field().name"
          >
            @if (row()) {
              @if (field().visible()) {
                <div class="own" [attr.data-control]="field().name">
                  <phx-checkbox
                    [formControl]="control()"
                    [label]="caption()"
                    [required]="required()"
                    [invalid]="invalid()"
                  />
                </div>
                @if (error(); as error) {
                  <phx-field-error class="under" [text]="error" />
                }
                @if (help(); as help) {
                  <p class="help under" [id]="helpId">{{ help }}</p>
                }
              }
              @for (member of beside(); track member.name) {
                @if (member.visible()) {
                  <keel-field inline [field]="member" />
                }
              }
            }
            @switch (row() ? null : drawn()) {
              @case ('phx-input') {
                <phx-input
                  [formControl]="control()"
                  [type]="inputType()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-textarea') {
                <phx-input
                  class="textarea"
                  multiline
                  [rows]="3"
                  [formControl]="control()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-password') {
                <phx-password
                  [formControl]="control()"
                  [showGenerate]="generate()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('keel-typed-field') {
                <keel-typed-field
                  [control]="control()"
                  [value]="state().value"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  [disabled]="disabled()"
                  [choices]="listed()"
                  [loading]="loading()"
                  [more]="more()"
                  [listName]="label()"
                  [buttonLabel]="choicesLabel()"
                  (opened)="search('')"
                  (chosen)="setValue($event)"
                  (loadMore)="loadMore()"
                />
              }
              @case ('phx-select') {
                @if (upload(); as upload) {
                  <div class="select-row">
                    <ng-container [ngTemplateOutlet]="selectControl" />
                    <div class="upload">
                      <input
                        #picker
                        class="upload__input"
                        type="file"
                        tabindex="-1"
                        aria-hidden="true"
                        [attr.accept]="upload.accept()"
                        (change)="pick($event)"
                      />
                      <button
                        phxButton
                        type="button"
                        [icon]="upload.busy() ? null : 'upload'"
                        class="upload__button"
                        [class.upload__button_held]="upload.busy() || !upload.ready()"
                        [disabled]="disabled()"
                        [attr.aria-disabled]="upload.busy() || !upload.ready() ? 'true' : null"
                        [attr.aria-busy]="upload.busy() ? 'true' : null"
                        (click)="open(picker)"
                      >
                        {{ uploadLabel() }}
                        @if (upload.busy()) {
                          <phx-loader [size]="16" />
                        }
                      </button>
                    </div>
                    <span class="upload__status" role="status" aria-live="polite">{{
                      uploadStatus()
                    }}</span>
                  </div>
                } @else {
                  <ng-container [ngTemplateOutlet]="selectControl" />
                }
                <ng-template #selectControl>
                  @for (source of [remote()]; track source) {
                    <phx-select
                      [formControl]="control()"
                      [options]="choices()"
                      [multiple]="multiple()"
                      [display]="multiple() ? 'chips' : 'summary'"
                      [remote]="remote() !== null"
                      [clearable]="clearable()"
                      [loading]="loading()"
                      [more]="more()"
                      (searchChange)="search($event)"
                      (loadMore)="loadMore()"
                      [placeholder]="placeholder()"
                      [required]="required()"
                      [error]="error()"
                      width="full"
                    />
                  }
                </ng-template>
              }
              @case ('phx-toggle') {
                <phx-toggle
                  [formControl]="control()"
                  [required]="required()"
                  [invalid]="invalid()"
                />
              }
              @case ('phx-checkbox') {
                <phx-checkbox
                  [formControl]="control()"
                  [label]="caption()"
                  [required]="required()"
                  [invalid]="invalid()"
                />
              }
              @case ('phx-switcher') {
                <phx-switcher
                  [formControl]="control()"
                  [options]="switcherOptions()"
                  [required]="required()"
                  [invalid]="invalid()"
                />
              }
              @case ('phx-slider') {
                <phx-slider
                  [formControl]="control()"
                  [min]="min() ?? 0"
                  [max]="max() ?? 100"
                  [step]="step()"
                  [unlimited]="unlimited()"
                  [unlimitedValue]="null"
                  [required]="required()"
                  [invalid]="invalid()"
                  width="full"
                />
                <phx-number-field
                  [formControl]="mirror"
                  [min]="min()"
                  [max]="max()"
                  [step]="step()"
                  [unlimited]="unlimited()"
                  [required]="required()"
                  [invalid]="invalid()"
                  width="full"
                />
              }
              @case ('phx-number-field') {
                <phx-number-field
                  [formControl]="control()"
                  [min]="min()"
                  [max]="max()"
                  [step]="step()"
                  [unlimited]="unlimited()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-date-field') {
                <phx-date-field
                  [value]="date()"
                  [locale]="locale()"
                  (change)="setDate($event)"
                  [placeholder]="placeholder()"
                  [disabled]="disabled()"
                  [required]="required()"
                  [error]="error()"
                />
              }
              @case ('phx-datetime-field') {
                <phx-datetime-field
                  [value]="datetime()"
                  [locale]="locale()"
                  (change)="setDatetime($event)"
                  [placeholder]="placeholder()"
                  [disabled]="disabled()"
                  [required]="required()"
                  [error]="error()"
                  [clearable]="!required()"
                />
              }
              @case ('phx-time-field') {
                <phx-time-field
                  [formControl]="control()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                />
              }
              @case ('phx-file-field') {
                <phx-file-field
                  [formControl]="control()"
                  [label]="label()"
                  [accept]="accept()"
                  [maxSize]="maxSize()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-list-field') {
                <phx-list-field
                  [formControl]="control()"
                  [columns]="columns()"
                  [rowKey]="rowKey"
                  [newRow]="newRow"
                  [max]="maxRows()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-code-editor') {
                @defer (on immediate) {
                  <phx-code-editor
                    [formControl]="control()"
                    [placeholder]="placeholder()"
                    [required]="required()"
                    [error]="error()"
                  />
                }
              }
              @case ('phx-tags-field') {
                <phx-tags-field
                  [formControl]="control()"
                  [placeholder]="placeholder()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-key-value-field') {
                <phx-key-value-field
                  [formControl]="control()"
                  [keyPattern]="keyPattern()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('phx-transfer-list') {
                <phx-transfer-list
                  [formControl]="control()"
                  [items]="transferItems()"
                  [loading]="loading()"
                  [required]="required()"
                  [error]="error()"
                  width="full"
                />
              }
              @case ('keel-matrix') {
                @defer (on immediate) {
                  <keel-matrix
                    [shape]="matrixShape()"
                    [columns]="matrixColumns()"
                    [choices]="matrixChoices()"
                    [value]="state().value"
                    [title]="matrixTitle()"
                    [errors]="matrixErrors()"
                    [disabled]="disabled()"
                    [loading]="loading()"
                    [error]="error()"
                    (valueChange)="setValue($event)"
                  />
                }
              }
            }
            @if (cut(); as cut) {
              <p class="cut">{{ cut }}</p>
            }
            @if (bare() && !row()) {
              @if (error(); as error) {
                <phx-field-error [text]="error" />
              }
            }
          </div>
          @if (!row()) {
            @if (help(); as help) {
              <p class="help" [id]="helpId">{{ help }}</p>
            }
          }
        </div>
      </phx-form-row>
    }
    <ng-template #plainNumber let-value>{{ value }}</ng-template>
  `,
  styles: `
    :host {
      display: block;
    }
    :host(.inline) {
      display: contents;
    }
    .own {
      min-width: 0;
      max-width: 100%;
    }
    .group {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      min-width: 0;
    }
    .group__title {
      font: var(--phx-heading-14);
      color: var(--phx-ink);
    }
    .group > .help {
      padding-top: 0;
    }
    .under {
      order: 1;
      flex-basis: 100%;
    }
    .select-row {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      gap: 8px;
      align-items: start;
      width: 100%;
    }
    .upload {
      position: relative;
    }
    .upload__input {
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      border: 0;
      opacity: 0;
    }
    .upload__button_held {
      color: var(--phx-ink-disabled);
      cursor: progress;
    }
    .upload__status {
      grid-column: 1 / -1;
      font: var(--phx-text-12);
      color: var(--phx-ink-muted);
    }
    .upload__status:empty {
      display: none;
    }
    @media (max-width: 640px) {
      .select-row {
        grid-template-columns: minmax(0, 1fr);
      }
    }
    :host(.narrow) phx-form-row {
      max-width: var(--keel-form-control-max, 640px);
    }
    .cell {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-self: stretch;
      width: 100%;
      min-width: 0;
    }
    .cell__control {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: flex-start;
      min-width: 0;
    }
    :host(.checkbox) .cell__control {
      justify-content: center;
      min-height: var(--phx-control-height);
    }
    :host(.checkbox) .cell__control_row {
      flex-flow: row wrap;
      place-content: flex-start;
      align-items: center;
      column-gap: 24px;
      padding-block: calc((var(--phx-control-height) - 20px) / 2);
    }
    :host ::ng-deep phx-transfer-list .side__hint,
    ::ng-deep div.option span.option__hint {
      font: var(--phx-text-14);
    }
    :host ::ng-deep .field.field_disabled {
      background-color: var(--phx-tonal);
    }
    .help {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .cut {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    :host phx-input.textarea ::ng-deep textarea {
      min-height: calc(3 * 18px + 14px);
    }
    @container keel-form (min-width: 880px) {
      :host(.narrow) phx-form-row {
        max-width: none;
      }
      .cell {
        display: grid;
        grid-template-columns: minmax(0, 1fr);
        column-gap: 24px;
        align-items: start;
      }
      :host(:not(.narrow)) .cell_help {
        grid-template-columns: minmax(0, 1fr) minmax(0, var(--keel-form-help-width, 260px));
      }
      :host(.narrow) .cell {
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
      .help.under {
        padding-top: 0;
      }
    }
  `,
  host: {
    '[class.narrow]': 'narrow()',
    '[class.checkbox]': "component() === 'phx-checkbox'",
    '[class.inline]': 'inline()',
    '[attr.data-field]': 'field().name',
  },
  providers: [
    {
      provide: PHX_LABELS,
      useFactory: (host: KeelFieldComponent): PhxLabels => host.labels,
      deps: [forwardRef(() => KeelFieldComponent)],
    },
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelFieldComponent {
  readonly field = input.required<FormField>();
  readonly beside = input<readonly FormField[]>([]);
  readonly inline = input(false, { transform: booleanAttribute });
  readonly alone = input(false, { transform: booleanAttribute });

  protected readonly mirror = new FormControl<number | null>(null);

  protected readonly helpId = `keel-field-help-${++helpSeq}`;
  protected readonly titleId = `keel-field-title-${helpSeq}`;

  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly destroyRef = inject(DestroyRef);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly parentLabels = inject(PHX_LABELS, { skipSelf: true });
  private readonly version = signal(0);

  readonly emptyLabel = computed(() => {
    const messages = this.i18n.messages();
    return (
      lookup(messages, `${this.field().labelKey}${EMPTY_SUFFIX}`) ??
      lookup(messages, UNLIMITED_KEY) ??
      this.parentLabels.unlimited
    );
  });
  readonly labels: PhxLabels = scopedLabels(this.parentLabels, this.emptyLabel);

  protected readonly control = computed(() => this.field().control);
  private readonly switched = computed(() => this.field().switched?.current() ?? null);
  private readonly remoteOptions = computed(() => this.switched()?.options ?? this.field().options);
  protected readonly mapping = computed(() => this.switched()?.mapping ?? this.field().mapping);
  protected readonly component = computed(() => this.mapping().component);
  protected readonly drawn = computed(() =>
    takesTyped(this.mapping(), this.field().keel) ? 'keel-typed-field' : this.component(),
  );
  readonly narrow = computed(() => !WIDE_COMPONENTS.includes(this.component()));
  protected readonly required = computed(() => this.field().required());
  protected readonly row = computed(() => this.beside().length > 0);
  protected readonly label = computed(() =>
    this.field().ui.beside ? '' : this.i18n.t(this.field().labelKey),
  );
  protected readonly help = computed(() => {
    const check = this.field().checkHintKey();
    if (check !== null && this.i18n.has(check)) {
      return this.i18n.t(check);
    }
    return this.field().help() ?? this.translate(this.field().hintKey);
  });
  protected readonly placeholder = computed(() => this.translate(this.field().placeholderKey));
  protected readonly caption = computed(
    () => this.translate(this.field().ui.caption ?? null) ?? this.label(),
  );
  protected readonly multiple = computed(
    () => member(this.mapping(), 'phx-select')?.multiple === true,
  );
  protected readonly state = computed<ControlState>(() => {
    this.version();
    const control = this.field().control;
    return {
      value: control.value,
      disabled: control.disabled,
      shown: control.touched || control.dirty,
      findings: findingsOf(control),
    };
  });
  protected readonly disabled = computed(() => this.state().disabled);
  protected readonly upload = computed(() =>
    this.mapping().component === 'phx-select' ? this.field().upload : null,
  );
  protected readonly uploadLabel = computed(() => this.i18n.t(UPLOAD_KEY));
  protected readonly uploadStatus = computed(() => {
    const notice = this.field().upload?.notice() ?? null;
    if (notice === null) {
      return '';
    }
    return this.i18n.t(notice.state === 'uploading' ? UPLOADING_KEY : UPLOADED_KEY, {
      name: notice.name,
    });
  });
  protected readonly error = computed(() => {
    const failure = this.field().upload?.failure() ?? null;
    if (failure !== null) {
      return this.i18n.t(failure.key, failure.params);
    }
    const { shown, findings } = this.state();
    const finding = (this.matrixFindings()?.rest ?? this.objectFindings()?.own ?? findings)[0];
    if (!shown || finding === undefined) {
      return null;
    }
    return this.say(finding);
  });
  protected readonly invalid = computed(() => this.error() !== null);
  protected readonly bare = computed(() => {
    const component = this.component();
    return (
      component === 'phx-toggle' ||
      component === 'phx-checkbox' ||
      component === 'phx-switcher' ||
      component === 'phx-slider'
    );
  });
  protected readonly inputType = computed(
    () => member(this.mapping(), 'phx-input')?.type ?? 'text',
  );
  protected readonly generate = computed(
    () => member(this.mapping(), 'phx-password')?.generate ?? false,
  );
  protected readonly remote = computed(() => member(this.mapping(), 'phx-select')?.remote ?? null);
  protected readonly clearable = computed(
    () =>
      this.field().ui.clearable === true &&
      this.field().nullable &&
      !this.required() &&
      !this.multiple() &&
      this.remote() !== null,
  );
  private readonly optionsSource = computed(
    () =>
      this.remoteOptions()?.func ??
      member(this.mapping(), 'phx-select')?.remote ??
      member(this.mapping(), 'phx-transfer-list')?.remote ??
      member(this.mapping(), 'keel-matrix')?.remote ??
      null,
  );
  protected readonly choices = computed<PhxSelectOption<string>[]>(() => {
    if (this.multiple()) {
      return withSelected(this.listed(), this.state().value);
    }
    const value = this.state().value;
    return this.switched() !== null && value !== ''
      ? withSelected(this.listed(), [value])
      : this.listed();
  });
  protected readonly listed = computed<PhxSelectOption<string>[]>(() => {
    const served = this.field().choices();
    if (served !== null) {
      return served.map((choice) => toSelectOption(this.worded(choice)));
    }
    const options = this.remoteOptions();
    if (options !== null) {
      return options.options().map((option) => this.worded(option));
    }
    return (member(this.mapping(), 'phx-select')?.choices ?? []).map((value) => this.choice(value));
  });
  protected readonly loading = computed(() => this.remoteOptions()?.loading() ?? false);
  protected readonly more = computed(() => this.remoteOptions()?.more() ?? false);
  protected readonly cut = computed(() => (this.field().cut() ? this.i18n.t(CUT_KEY) : null));
  protected readonly choicesLabel = computed(() => this.i18n.t(CHOICES_KEY));
  protected readonly switcherOptions = computed<PhxSwitcherOption<string>[]>(() => {
    const served = this.field().choices();
    if (served !== null) {
      return served.map(toSelectOption);
    }
    return (member(this.mapping(), 'phx-switcher')?.choices ?? []).map((value) =>
      this.choice(value),
    );
  });
  protected readonly accept = computed(() => {
    const types = member(this.mapping(), 'phx-file-field')?.accept ?? [];
    return types.length === 0 ? null : types.join(',');
  });
  protected readonly maxSize = computed(
    () => member(this.mapping(), 'phx-file-field')?.maxSize ?? null,
  );
  protected readonly min = computed(() => this.numeric()?.min ?? null);
  protected readonly max = computed(() => this.numeric()?.max ?? null);
  protected readonly step = computed(() => this.numeric()?.step ?? 1);
  protected readonly unlimited = computed(() => this.numeric()?.unlimited ?? false);
  protected readonly number = computed(() => {
    const value = this.state().value;
    return typeof value === 'number' ? value : null;
  });
  protected readonly locale = computed(() => this.dates.locale());
  protected readonly date = computed<PhxDateValue>(() => {
    const value = this.state().value;
    return typeof value === 'string' ? parseIsoDate(value) : null;
  });
  protected readonly datetime = computed<string | null>(() => {
    const value = this.state().value;
    return typeof value === 'string' ? value : null;
  });
  protected readonly columns = computed<PhxColumn<ListRow>[]>(() =>
    (member(this.mapping(), 'phx-list-field')?.columns ?? []).map((column) =>
      this.listColumn(column),
    ),
  );
  private readonly plainNumber = viewChild<TemplateRef<PhxCellContext<ListRow>>>('plainNumber');
  protected readonly rowKey = listRowKey;
  protected readonly maxRows = computed(
    () => member(this.mapping(), 'phx-list-field')?.maxRows ?? null,
  );
  protected readonly newRow = (): ListRow => ({
    ...member(this.mapping(), 'phx-list-field')?.blank,
  });

  protected readonly keyPattern = computed(
    () => member(this.mapping(), 'phx-key-value-field')?.keyPattern ?? null,
  );
  protected readonly transferItems = computed<PhxTransferItem[]>(() => {
    const served = this.field().choices() ?? this.remoteOptions()?.choices() ?? null;
    if (served !== null) {
      return served.map((choice) => toTransferItem(this.worded(choice)));
    }
    return (member(this.mapping(), 'phx-transfer-list')?.choices ?? []).map((value) => ({
      id: value,
      label: this.choice(value).label,
    }));
  });

  protected readonly matrixShape = computed(
    () => member(this.mapping(), 'keel-matrix')?.shape ?? { key: '', columns: [] },
  );
  protected readonly matrixChoices = computed<readonly Choice[]>(() =>
    (this.field().choices() ?? this.remoteOptions()?.choices() ?? []).map((choice) =>
      this.worded(choice),
    ),
  );
  protected readonly matrixColumns = computed<MatrixColumnLabel[]>(() =>
    this.matrixShape().columns.map((column) => {
      const short = this.i18n.t(`${this.field().labelKey}.${column.name}`);
      const full = `${this.field().labelKey}.${column.name}.full`;
      return { name: column.name, short, full: this.i18n.has(full) ? this.i18n.t(full) : short };
    }),
  );
  protected readonly matrixTitle = computed(() => {
    const title = `${this.field().labelKey}.title`;
    return this.i18n.has(title) ? this.i18n.t(title) : this.label();
  });
  protected readonly matrixErrors = computed<Record<string, MatrixRowError>>(() => {
    const rows = this.state().shown ? (this.matrixFindings()?.rows ?? null) : null;
    const errors: Record<string, MatrixRowError> = {};
    for (const [key, held] of rows ?? []) {
      const { finding } = held[0];
      errors[key] = {
        message: this.say(finding),
        columns: held.flatMap((entry) => (entry.column === null ? [] : [entry.column])),
      };
    }
    return errors;
  });

  private readonly matrixFindings = computed<MatrixFindings | null>(() => {
    const matrix = member(this.mapping(), 'keel-matrix');
    if (matrix === null) {
      return null;
    }
    const { findings, value } = this.state();
    return splitFindings(
      findings,
      this.field().name,
      submittedRows(value, matrix.shape),
      matrix.shape.key,
    );
  });

  private readonly objectFindings = computed(() => {
    const object = member(this.mapping(), 'keel-object');
    return object === null
      ? null
      : splitObjectFindings(
          this.state().findings,
          this.field().name,
          object.properties.map((property) => property.name),
        );
  });

  private readonly numeric = computed(
    () => member(this.mapping(), 'phx-slider') ?? member(this.mapping(), 'phx-number-field'),
  );

  constructor() {
    afterNextRender(() => {
      this.describe();
      if (typeof MutationObserver === 'undefined') {
        return;
      }
      const observer = new MutationObserver(() => this.describe());
      observer.observe(this.element.nativeElement, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['aria-describedby'],
      });
      this.destroyRef.onDestroy(() => observer.disconnect());
    });
    effect((onCleanup) => {
      const subscription = this.field().control.events.subscribe(() =>
        this.version.update((version) => version + 1),
      );
      onCleanup(() => subscription.unsubscribe());
    });
    effect(() => {
      const value = this.number();
      const disabled = this.disabled();
      untracked(() => this.reflect(value, disabled));
    });
    effect(() => {
      const listed =
        member(this.mapping(), 'phx-transfer-list') ?? member(this.mapping(), 'keel-matrix');
      const options = listed ? this.remoteOptions() : null;
      untracked(() => options?.search(''));
    });
    effect(() => {
      const options = member(this.mapping(), 'keel-matrix') ? this.remoteOptions() : null;
      if (options?.more() && !options.loading() && options.failure() === null) {
        untracked(() => options.loadMore());
      }
    });
    this.mirror.events.pipe(takeUntilDestroyed()).subscribe((event) => {
      if (event instanceof ValueChangeEvent && event.value !== this.control().value) {
        this.setValue(event.value);
      } else if (event instanceof TouchedChangeEvent && event.touched) {
        this.control().markAsTouched();
      }
    });
  }

  protected setValue(value: unknown): void {
    const control = this.control();
    control.markAsDirty();
    control.markAsTouched();
    control.setValue(value);
  }

  protected setDate(value: PhxDateValue): void {
    this.setValue(value instanceof Date ? formatIsoDate(value) : null);
  }

  protected setDatetime(value: string | null): void {
    this.setValue(value === null ? null : utcInstant(value));
  }

  protected open(picker: HTMLInputElement): void {
    const upload = this.field().upload;
    if (upload !== null && upload.ready() && !upload.busy()) {
      picker.click();
    }
  }

  protected pick(event: Event): void {
    const input = event.target as HTMLInputElement;
    const file = input.files?.item(0) ?? null;
    input.value = '';
    if (file !== null) {
      this.field().upload?.choose(file);
    }
  }

  protected search(query: string): void {
    this.remoteOptions()?.search(query);
  }

  protected loadMore(): void {
    this.remoteOptions()?.loadMore();
  }

  private describe(): void {
    const name = this.field().name;
    const root = Array.from(
      this.element.nativeElement.querySelectorAll<HTMLElement>('[data-control]'),
    ).find((element) => element.dataset['control'] === name);
    const target = root === undefined ? null : describedTarget(root);
    if (target === null) {
      return;
    }
    const ids = (target.getAttribute('aria-describedby') ?? '')
      .split(/\s+/)
      .filter((id) => id !== '' && id !== this.helpId);
    if (this.help()) {
      ids.push(this.helpId);
    }
    const next = ids.join(' ');
    if (next === '') {
      target.removeAttribute('aria-describedby');
    } else if (target.getAttribute('aria-describedby') !== next) {
      target.setAttribute('aria-describedby', next);
    }
  }

  private reflect(value: number | null, disabled: boolean): void {
    if (this.mirror.value !== value) {
      this.mirror.setValue(value, { emitEvent: false });
    }
    if (this.mirror.disabled !== disabled) {
      if (disabled) {
        this.mirror.disable({ emitEvent: false });
      } else {
        this.mirror.enable({ emitEvent: false });
      }
    }
  }

  private say(finding: FieldError): string {
    return this.i18n.t(finding.key ?? finding.code ?? 'keel.error.validation', finding.params);
  }

  private translate(key: string | null): string | null {
    return key === null ? null : this.i18n.t(key);
  }

  private choice(value: string): { value: string; label: string } {
    return { value, label: this.i18n.t(`${this.field().labelKey}.${value}`) };
  }

  private worded<T extends { hint?: string | null }>(choice: T): T {
    if (this.optionsSource() !== ACCOUNT_OPTIONS || !choice.hint) {
      return choice;
    }
    const key = `${ACCOUNT_KIND_PREFIX}${choice.hint}`;
    return this.i18n.has(key) ? { ...choice, hint: this.i18n.t(key) } : choice;
  }

  private listColumn({ name, choices, numeric, min, max }: ListColumn): PhxColumn<ListRow> {
    const prefix = entityPrefix(this.field().labelKey);
    const column: PhxColumn<ListRow> = {
      key: name,
      label: this.i18n.t(`${prefix}.column.${name}`),
      editable: true,
    };
    if (choices !== null) {
      column.edit = {
        options: choices.map((value) => {
          const key = `${prefix}.${name}.${value}`;
          return { value, label: this.i18n.has(key) ? this.i18n.t(key) : value };
        }),
      };
    } else if (numeric) {
      column.type = 'number';
      column.edit = { min, max };
      column.template = this.plainNumber();
    }
    return column;
  }
}

function describedTarget(root: Element): Element | null {
  const host = root.querySelector(DESCRIBED_HOSTS);
  if (host !== null) {
    return host;
  }
  return (
    Array.from(root.querySelectorAll(DESCRIBED_CONTROLS)).find(
      (element) => element.closest('[aria-hidden="true"]') === null,
    ) ?? null
  );
}

function withSelected(
  listed: PhxSelectOption<string>[],
  value: unknown,
): PhxSelectOption<string>[] {
  const known = new Set(listed.map((option) => option.value));
  const unknown = (Array.isArray(value) ? value : []).filter(
    (entry): entry is string => typeof entry === 'string' && !known.has(entry),
  );
  return [...listed, ...unknown.map((entry) => ({ value: entry, label: entry }))];
}

function toTransferItem(choice: Choice): PhxTransferItem {
  return { id: choice.value, label: choice.label, hint: choice.hint ?? null };
}

function member<C extends ControlMapping['component']>(
  mapping: ControlMapping,
  component: C,
): Extract<ControlMapping, { component: C }> | null {
  return mapping.component === component
    ? (mapping as Extract<ControlMapping, { component: C }>)
    : null;
}

function parseIsoDate(value: string): Date | null {
  const match = ISO_DATE.exec(value);
  if (match === null) {
    return null;
  }
  const date = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  return Number.isNaN(date.getTime()) ? null : date;
}

function formatIsoDate(date: Date): string {
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${date.getFullYear()}-${month}-${day}`;
}

function scopedLabels(parent: PhxLabels, unlimited: () => string): PhxLabels {
  return Object.defineProperty({ ...parent }, 'unlimited', {
    enumerable: true,
    get: unlimited,
  });
}
