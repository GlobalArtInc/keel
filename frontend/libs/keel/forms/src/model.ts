import { computed, signal, untracked, type Signal, type WritableSignal } from '@angular/core';
import { FormControl, FormGroup, type AbstractControl, type ValidatorFn } from '@angular/forms';
import type { KeelClient } from '@globalart/keel/client';
import {
  entityPrefix,
  type Choice,
  type Context,
  type ContextPrincipal,
  type Descriptor,
  type Envelope,
  type Expr,
  type FieldError,
  type FieldUi,
  type KeelAttrs,
  type Notice,
  type PageNote,
  type ScreenPage,
  type UiAttrs,
} from '@globalart/keel/meta';
import { Subject, Subscription } from 'rxjs';
import { applyConditions, contextOf, holds, type ConditionScope } from './conditions';
import {
  fieldSchemaOf,
  isChecked,
  mapControl,
  takesTyped,
  type ControlMapping,
  type FieldSchema,
} from './mapping';
import {
  defaultOf,
  dropSecretProperties,
  isBlankObject,
  propertyValue,
  splitObjectFindings,
} from './object';
import { RemoteOptions } from './options';
import { OptionsSwitch } from './options-by';
import { RECOMPUTE_DEBOUNCE_MS, bindRecompute } from './recompute';
import { defsOf, isObject, propertiesOf, requiredOf, type JsonObject } from './schema';
import { newIdempotencyKey, submitForm } from './submit';
import { RemoteUpload } from './upload';
import { FINDINGS, fieldValidator, findingsOf, isEmptyValue } from './validators';
import type { KeelWidget } from './widgets';

export type FormMode = 'create' | 'edit';

export const MAIN_PAGE = 'main';

const MAX_PART_DEPTH = 8;

export interface FormOptions {
  mode?: FormMode;
  params?: Record<string, unknown>;
  principal?: ContextPrincipal | null;
  values?: Record<string, unknown>;
  widgets?: readonly KeelWidget[];
  client?: KeelClient;
}

export interface FormField {
  readonly name: string;
  readonly labelKey: string;
  readonly hintKey: string | null;
  readonly help: Signal<string | null>;
  readonly checkHintKey: Signal<string | null>;
  readonly placeholderKey: string | null;
  readonly schema: JsonObject;
  readonly nullable: boolean;
  readonly keel: KeelAttrs;
  readonly ui: UiAttrs;
  readonly conditions: FieldUi;
  readonly mapping: ControlMapping;
  readonly control: FormControl<unknown>;
  readonly options: RemoteOptions | null;
  readonly switched: OptionsSwitch | null;
  readonly upload: RemoteUpload | null;
  readonly choices: WritableSignal<readonly Choice[] | null>;
  readonly cut: WritableSignal<boolean>;
  readonly visible: Signal<boolean>;
  readonly required: Signal<boolean>;
  readonly readonly: Signal<boolean>;
  readonly parts: readonly FormField[];
}

export interface FormNote {
  readonly note: PageNote;
  readonly visible: Signal<boolean>;
}

export interface FormPage {
  readonly id: string;
  readonly labelKey: string;
  readonly showIf: Expr | null;
  readonly validate: string | null;
  readonly note: FormNote | null;
  readonly notesAfter: readonly FormNote[];
  readonly hintKey: string | null;
  readonly hint: Signal<string | null>;
  readonly notices: Signal<readonly Notice[]>;
  readonly fields: readonly FormField[];
  readonly visible: Signal<boolean>;
}

export type FormControls = Record<string, FormControl<unknown>>;

export interface KeelForm {
  readonly descriptor: Descriptor;
  readonly name: string;
  readonly title: string;
  readonly mode: FormMode;
  readonly key: string | null;
  readonly group: FormGroup<FormControls>;
  readonly pages: readonly FormPage[];
  readonly fields: readonly FormField[];
  readonly visiblePages: Signal<readonly FormPage[]>;
  readonly values: Signal<Record<string, unknown>>;
  readonly answer: WritableSignal<Record<string, unknown>>;
  readonly context: Signal<Context>;
  readonly widgets: readonly KeelWidget[];
  readonly client: KeelClient | null;
  readonly unmapped: WritableSignal<readonly FieldError[]>;
  readonly pending: Signal<boolean>;
  readonly uploading: Signal<boolean>;
  field(name: string): FormField | undefined;
  page(id: string): FormPage | undefined;
  submit<T = unknown>(): Promise<Envelope<T> | null>;
  destroy(): void;
}

export function buildForm(descriptor: Descriptor, options: FormOptions = {}): KeelForm {
  const params = isObject(descriptor.params) ? descriptor.params : {};
  const properties = propertiesOf(params);
  const defs = defsOf(params);
  const requiredNames = requiredOf(params);
  const key = descriptor.key ?? null;
  const screenParams = options.params ?? {};
  const given = options.values ?? {};
  const mode = options.mode ?? modeOf(key, screenParams, given);
  const initial = mode === 'create' ? { ...carriedOf(screenParams, given), ...given } : given;
  const scope: ConditionScope = {
    mode,
    principal: options.principal ?? null,
    params: screenParams,
  };
  const values = signal<Record<string, unknown>>({});
  const answer = signal<Record<string, unknown>>({ ...given });
  const client = options.client ?? null;
  const site: Site = {
    prefix: entityPrefix(descriptor.name),
    properties,
    defs,
    requiredNames,
    conditions: descriptor.ui?.fields ?? {},
    context: computed(() => contextOf(values(), scope)),
    values,
    answer,
    initial,
    client,
    scope: screenParams,
  };
  const pages: FormPage[] = [];
  const seen = new Set<string>();
  for (const declared of pagesOf(descriptor, properties)) {
    const showIf = declared.show_if ?? null;
    const visible = computed(() => holds(showIf, site.context(), true));
    const fields: FormField[] = [];
    for (const name of declared.fields ?? []) {
      if (seen.has(name) || !Object.hasOwn(properties, name)) {
        continue;
      }
      seen.add(name);
      const field = buildField(name, visible, site);
      if (name === key && isEmptyValue(field.control.value) && !isEmptyValue(screenParams[name])) {
        field.control.setValue(screenParams[name], { emitEvent: false });
      }
      fields.push(field);
    }
    pages.push({
      id: declared.id,
      labelKey: `${site.prefix}.page.${declared.id}`,
      showIf,
      validate: declared.validate ?? null,
      note: declared.note ? noteOf(declared.note, site) : null,
      notesAfter: (declared.note_after ?? []).map((note) => noteOf(note, site)),
      hintKey: declared.hint ?? null,
      hint: computed(() => hintOf(declared.hint_from ?? null, site.answer())),
      notices: computed(() => noticesOf(declared.notes_from ?? null, site.answer())),
      fields: fields.sort(byOrder),
      visible,
    });
  }
  const fields = pages.flatMap((page) => page.fields);
  const controls: FormControls = {};
  for (const name of Object.keys(properties)) {
    const field = fields.find((entry) => entry.name === name);
    if (field !== undefined) {
      controls[name] = field.control;
      continue;
    }
    const seed = name === key ? { [name]: initial[name] ?? screenParams[name] } : initial;
    controls[name] = new FormControl<unknown>(initialOf(shapeOf(name, site), seed));
  }

  const group = new FormGroup<FormControls>(controls);
  values.set(group.getRawValue());
  revalidateChoices(fields);
  followSelectors(fields, values());
  const visiblePages = computed(() => pages.filter((page) => page.visible()));
  const teardown = new Subscription();
  const refused = new Subject<void>();
  const submitting = signal(false);
  const uploading = computed(() => fields.some((field) => field.upload?.busy() ?? false));
  let idempotencyKey: string | null = null;
  const form: KeelForm = {
    descriptor,
    name: descriptor.name,
    title: descriptor.ui?.title ?? descriptor.name,
    mode,
    key,
    group,
    pages,
    fields,
    visiblePages,
    values: values.asReadonly(),
    answer,
    context: site.context,
    widgets: options.widgets ?? [],
    client,
    unmapped: signal<readonly FieldError[]>([]),
    pending: submitting.asReadonly(),
    uploading,
    field: (name) => fields.find((field) => field.name === name),
    page: (id) => pages.find((page) => page.id === id),
    submit: async <T>() => {
      if (client === null) {
        throw new TypeError(`the form ${descriptor.name} was built without a client`);
      }
      if (uploading()) {
        return null;
      }
      idempotencyKey ??= newIdempotencyKey();
      submitting.set(true);
      try {
        const envelope = await submitForm<T>(form, client, idempotencyKey);
        if (envelope?.ok) {
          idempotencyKey = null;
        } else if (envelope !== null) {
          for (const field of fields.filter((held) => !isTyped(held))) {
            field.options?.refresh();
            field.switched?.current()?.options.refresh();
          }
          refused.next();
        }
        return envelope;
      } finally {
        submitting.set(false);
      }
    },
    destroy: () => {
      teardown.unsubscribe();
      for (const field of fields) {
        field.options?.destroy();
        field.switched?.destroy();
        field.upload?.destroy();
      }
    },
  };
  for (const field of fields) {
    teardown.add(bindParts(field));
  }
  applyConditions(form);
  let applying = false;
  teardown.add(
    group.valueChanges.subscribe(() => {
      if (applying) {
        return;
      }
      applying = true;
      try {
        values.set(group.getRawValue());
        applyConditions(form);
        revalidateChoices(form.fields);
        followSelectors(form.fields, values());
      } finally {
        applying = false;
      }
    }),
  );
  if (client !== null) {
    teardown.add(bindRecompute(form, client, RECOMPUTE_DEBOUNCE_MS, refused));
  }
  return form;
}

interface Site {
  prefix: string;
  properties: JsonObject;
  defs: JsonObject;
  requiredNames: string[];
  conditions: Record<string, FieldUi>;
  context: Signal<Context>;
  values: Signal<Record<string, unknown>>;
  answer: Signal<Record<string, unknown>>;
  initial: Record<string, unknown>;
  client: KeelClient | null;
  scope: Record<string, unknown>;
}

function buildField(name: string, pageVisible: Signal<boolean>, site: Site): FormField {
  const shape = shapeOf(name, site);
  const own: FieldUi = site.conditions[name] ?? {};
  const required = computed(() =>
    own.required_if
      ? holds(own.required_if, site.context(), false)
      : site.requiredNames.includes(name),
  );
  const mapping = mapControl(shape);
  const properties = mapping.component === 'keel-object' ? mapping.properties : undefined;
  const initial = initialOf(shape, site.initial);
  const control = new FormControl<unknown>(
    properties === undefined ? initial : dropSecretProperties(initial, properties),
    {
      validators: fieldValidator({
        name,
        schema: shape.schema,
        defs: site.defs,
        required,
        siblings: () => untracked(site.values),
        properties,
      }),
    },
  );
  const labelKey = `${site.prefix}.${name}`;
  const options = remoteOptionsOf(shape, site);
  if (options !== null && !takesTyped(mapping, shape.keel)) {
    for (const value of pickedOf(mapping, control.value)) {
      options.resolve(value);
    }
  }
  const field: Omit<FormField, 'parts'> = {
    name,
    labelKey,
    hintKey: shape.ui.help ?? null,
    help: computed(() => helpOf(shape.ui, site.answer())),
    checkHintKey: computed(() => checkHintKeyOf(labelKey, shape.keel, site.values)),
    placeholderKey: shape.ui.placeholder ?? null,
    schema: shape.schema,
    nullable: shape.nullable,
    keel: shape.keel,
    ui: shape.ui,
    conditions: own,
    mapping,
    control,
    options,
    switched: optionsSwitchOf(shape, site),
    upload: remoteUploadOf(shape, mapping, control, options, site),
    choices: signal<readonly Choice[] | null>(null),
    cut: signal(false),
    visible: computed(() => pageVisible() && holds(own.show_if, site.context(), true)),
    required,
    readonly: computed(() => holds(own.readonly_if, site.context(), false)),
  };
  const held = computed(() => site.values()[name]);
  return { ...field, parts: partsOf(field, held, site, 0) };
}

function partsOf(
  parent: Omit<FormField, 'parts'>,
  held: Signal<unknown>,
  site: Site,
  depth: number,
): FormField[] {
  const mapping = parent.mapping;
  if (mapping.component !== 'keel-object' || depth >= MAX_PART_DEPTH) {
    return [];
  }
  const names = mapping.properties.map((property) => property.name);
  return mapping.properties
    .map((shape) => {
      const name = `${parent.name}.${shape.name}`;
      const labelKey = `${parent.labelKey}.${shape.name}`;
      const inner = mapping.required.includes(shape.name);
      const value = computed(() => propertyValue(held(), shape.name));
      const part: Omit<FormField, 'parts'> = {
        name,
        labelKey,
        hintKey: shape.ui.help ?? null,
        help: computed(() => helpOf(shape.ui, site.answer())),
        checkHintKey: computed(() => checkHintKeyOf(labelKey, shape.keel, () => objectOf(held()))),
        placeholderKey: shape.ui.placeholder ?? null,
        schema: shape.schema,
        nullable: shape.nullable,
        keel: shape.keel,
        ui: shape.ui,
        conditions: {},
        mapping: mapControl(shape),
        control: new FormControl<unknown>(
          partValue(parent.control.value, shape.name, defaultOf(shape)),
          { validators: partValidator(parent.control, parent.name, shape.name, names) },
        ),
        options: null,
        switched: null,
        upload: null,
        choices: signal<readonly Choice[] | null>(null),
        cut: signal(false),
        visible: parent.visible,
        required: computed(
          () => inner && (parent.required() || !isBlankObject(held(), mapping.properties)),
        ),
        readonly: parent.readonly,
      };
      return { ...part, parts: partsOf(part, value, site, depth + 1) };
    })
    .sort(byOrder);
}

function partValue(held: unknown, property: string, initial: unknown): unknown {
  const value = propertyValue(held, property);
  return value === undefined ? initial : value;
}

function partValidator(
  parent: AbstractControl,
  field: string,
  property: string,
  names: readonly string[],
): ValidatorFn {
  return () => {
    const findings = splitObjectFindings(findingsOf(parent), field, names).parts.get(property);
    return findings === undefined ? null : { [FINDINGS]: findings };
  };
}

function bindParts(field: FormField): Subscription {
  const bound = new Subscription();
  const { mapping, control: parent } = field;
  if (mapping.component !== 'keel-object') {
    return bound;
  }
  const names = mapping.properties.map((property) => property.name);
  const links = mapping.properties.flatMap((shape) => {
    const part = field.parts.find((entry) => entry.name === `${field.name}.${shape.name}`);
    return part === undefined ? [] : [{ part, property: shape.name, initial: defaultOf(shape) }];
  });
  let reflecting = false;
  const reflect = (): void => {
    const findings = splitObjectFindings(findingsOf(parent), field.name, names).parts;
    const outer = reflecting;
    reflecting = true;
    try {
      for (const { part, property, initial } of links) {
        const control = part.control;
        const value = partValue(parent.value, property, initial);
        if (!Object.is(control.value, value)) {
          control.setValue(value);
        }
        if (control.disabled !== parent.disabled) {
          if (parent.disabled) {
            control.disable();
          } else {
            control.enable();
          }
        }
        const own = findings.get(property);
        control.setErrors(own === undefined ? null : { [FINDINGS]: own });
        if (parent.touched) {
          control.markAsTouched();
        }
      }
    } finally {
      reflecting = outer;
    }
  };
  for (const { part, property, initial } of links) {
    bound.add(bindParts(part));
    bound.add(
      part.control.valueChanges.subscribe((value) => {
        if (reflecting || Object.is(value, partValue(parent.value, property, initial))) {
          return;
        }
        parent.setValue({ ...objectOf(parent.value), [property]: value });
        parent.markAsDirty();
      }),
    );
  }
  bound.add(parent.events.subscribe(reflect));
  reflect();
  return bound;
}

function objectOf(value: unknown): JsonObject {
  return isObject(value) ? value : {};
}

function pickedOf(mapping: ControlMapping, value: unknown): string[] {
  const listed = mapping.component === 'phx-select' && mapping.multiple === true;
  const values = listed && Array.isArray(value) ? value : [value];
  return values.filter((entry): entry is string => typeof entry === 'string');
}

function helpOf(ui: UiAttrs, answer: Record<string, unknown>): string | null {
  return hintOf(ui.helpFrom ?? null, answer);
}

function hintOf(member: string | null, answer: Record<string, unknown>): string | null {
  const served = member === null ? undefined : answer[member];
  return typeof served === 'string' && served.trim() !== '' ? served : null;
}

function noticesOf(member: string | null, answer: Record<string, unknown>): readonly Notice[] {
  const served = member === null ? undefined : answer[member];
  return Array.isArray(served) ? served.filter(isNotice) : [];
}

function isNotice(value: unknown): value is Notice {
  return isObject(value) && typeof value['tone'] === 'string' && typeof value['title'] === 'string';
}

function noteOf(note: PageNote, site: Site): FormNote {
  const showIf = note.show_if ?? null;
  return { note, visible: computed(() => holds(showIf, site.context(), true)) };
}

function checkHintKeyOf(
  labelKey: string,
  keel: KeelAttrs,
  values: () => Record<string, unknown>,
): string | null {
  const source = keel.checkBy?.field;
  const value = source === undefined ? undefined : values()[source];
  return typeof value === 'string' ? `${labelKey}.hint.${value}` : null;
}

function revalidateChoices(fields: readonly FormField[]): void {
  for (const field of fields) {
    if (field.keel.checkBy !== undefined) {
      field.control.updateValueAndValidity({ emitEvent: false });
    }
  }
}

function remoteOptionsOf(shape: FieldSchema, site: Site): RemoteOptions | null {
  const func = shape.keel.options ?? null;
  if (func === null || site.client === null) {
    return null;
  }
  return new RemoteOptions(site.client, func, site.scope);
}

function optionsSwitchOf(shape: FieldSchema, site: Site): OptionsSwitch | null {
  const by = shape.keel.optionsBy ?? null;
  if (by === null || (shape.keel.options ?? null) !== null || site.client === null) {
    return null;
  }
  return new OptionsSwitch(
    site.client,
    by,
    site.scope,
    shape.keel.check ?? null,
    isChecked(shape.keel),
  );
}

function isTyped(field: FormField): boolean {
  return takesTyped(field.switched?.current()?.mapping ?? field.mapping, field.keel);
}

function followSelectors(fields: readonly FormField[], values: Record<string, unknown>): void {
  for (const field of fields) {
    field.switched?.follow(values, field.control.value);
  }
}

function remoteUploadOf(
  shape: FieldSchema,
  mapping: ControlMapping,
  control: FormControl<unknown>,
  options: RemoteOptions | null,
  site: Site,
): RemoteUpload | null {
  const func = shape.keel.upload ?? null;
  if (func === null || options === null || site.client === null) {
    return null;
  }
  if (mapping.component !== 'phx-select' || mapping.multiple === true) {
    return null;
  }
  return new RemoteUpload(site.client, func, control, options);
}

function shapeOf(name: string, site: Site): FieldSchema {
  return fieldSchemaOf(name, site.properties[name], site.defs);
}

function carriedOf(
  params: Record<string, unknown>,
  given: Record<string, unknown>,
): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(params).filter(
      ([name, value]) => given[name] === undefined && value !== undefined,
    ),
  );
}

function modeOf(
  key: string | null,
  params: Record<string, unknown>,
  values: Record<string, unknown>,
): FormMode {
  if (key === null) {
    return 'create';
  }
  return isEmptyValue(params[key] ?? values[key]) ? 'create' : 'edit';
}

function pagesOf(descriptor: Descriptor, properties: JsonObject): ScreenPage[] {
  const pages = descriptor.ui?.pages ?? [];
  if (pages.length > 0) {
    return pages;
  }
  const fields = Object.keys(properties).filter((name) => name !== descriptor.key);
  return [{ id: MAIN_PAGE, fields }];
}

function initialOf(shape: FieldSchema, values: Record<string, unknown>): unknown {
  if (Object.hasOwn(values, shape.name) && values[shape.name] !== undefined) {
    return values[shape.name];
  }
  return defaultOf(shape);
}

function byOrder(left: FormField, right: FormField): number {
  const first = orderOf(left);
  const second = orderOf(right);
  return first === second ? 0 : first < second ? -1 : 1;
}

function orderOf(field: FormField): number {
  return field.ui.order ?? Number.POSITIVE_INFINITY;
}
