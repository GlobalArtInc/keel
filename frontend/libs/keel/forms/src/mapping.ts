import type { Check, Control, KeelAttrs, UiAttrs } from '@globalart/keel/meta';
import { matrixShapeOf, type MatrixShape } from './matrix';
import {
  enumOf,
  isObject,
  numberOf,
  propertiesOf,
  requiredOf,
  resolveSchema,
  type JsonObject,
  type ResolvedSchema,
} from './schema';

export interface FieldSchema {
  name: string;
  schema: JsonObject;
  nullable: boolean;
  type: string | null;
  keel: KeelAttrs;
  ui: UiAttrs;
  defs: JsonObject;
}

export type InputType = 'text' | 'email' | 'url';

export interface ListColumn {
  name: string;
  choices: string[] | null;
  numeric: boolean;
  min: number | null;
  max: number | null;
}

interface ListShape {
  columns: ListColumn[];
  blank: JsonObject;
  maxRows: number | null;
}

export type ControlMapping = { preset: Check | null } & (
  | { component: 'phx-input'; type: InputType }
  | { component: 'phx-textarea' }
  | { component: 'phx-password'; generate: boolean }
  | { component: 'phx-select'; choices: string[]; remote: string | null; multiple?: true }
  | { component: 'phx-toggle' }
  | { component: 'phx-checkbox' }
  | { component: 'phx-switcher'; choices: string[] }
  | { component: 'phx-slider'; min: number; max: number; step: number; unlimited: boolean }
  | {
      component: 'phx-number-field';
      min: number | null;
      max: number | null;
      step: number;
      unlimited: boolean;
    }
  | { component: 'phx-date-field' }
  | { component: 'phx-datetime-field' }
  | { component: 'phx-time-field' }
  | { component: 'phx-file-field'; accept: string[]; maxSize: number | null }
  | ({ component: 'phx-list-field' } & ListShape)
  | { component: 'phx-code-editor' }
  | { component: 'phx-tags-field' }
  | { component: 'phx-key-value-field'; keyPattern: string | null }
  | { component: 'phx-transfer-list'; choices: string[]; remote: string | null }
  | { component: 'keel-matrix'; shape: MatrixShape; remote: string | null }
  | { component: 'keel-object'; properties: FieldSchema[]; required: string[] }
);

export type PhxControl = ControlMapping['component'];

export const CONTROLS: readonly Control[] = [
  'input',
  'password',
  'select',
  'toggle',
  'switcher',
  'slider',
  'date',
  'time',
  'file',
  'list',
  'code',
  'tags',
  'key_value',
  'transfer',
  'matrix',
  'textarea',
  'checkbox',
];

export function isChecked(keel: KeelAttrs): boolean {
  return (keel.check ?? keel.checkBy ?? null) !== null;
}

export function takesTyped(mapping: ControlMapping, keel: KeelAttrs): boolean {
  return (
    mapping.component === 'phx-select' &&
    mapping.multiple !== true &&
    mapping.remote !== null &&
    isChecked(keel)
  );
}

export function fieldSchemaOf(name: string, property: unknown, defs: JsonObject): FieldSchema {
  const resolved = resolveSchema(property, defs);
  return {
    name,
    schema: resolved.schema,
    nullable: resolved.nullable,
    type: resolved.type,
    keel: attrsOf<KeelAttrs>(resolved.schema['x-keel']),
    ui: attrsOf<UiAttrs>(resolved.schema['x-ui']),
    defs,
  };
}

export function mapControl(field: FieldSchema): ControlMapping {
  const preset = field.keel.check ?? null;
  const asked = field.ui.control;
  const masked = asked === 'textarea' || asked === 'code' ? asked : 'password';
  const control = field.keel.secret ? masked : (asked ?? inferControl(field));
  switch (control) {
    case 'input':
      return { component: 'phx-input', type: inputType(field.schema), preset };
    case 'textarea':
      return { component: 'phx-textarea', preset };
    case 'password':
      return { component: 'phx-password', generate: field.ui.generate === true, preset };
    case 'select': {
      const multiple = field.type === 'array';
      return {
        component: 'phx-select',
        choices: field.keel.options
          ? []
          : (enumOf(multiple ? itemsOf(field).schema : field.schema) ?? []),
        remote: field.keel.options ?? null,
        ...(multiple ? { multiple } : {}),
        preset,
      };
    }
    case 'toggle':
      return { component: 'phx-toggle', preset };
    case 'checkbox':
      return { component: 'phx-checkbox', preset };
    case 'switcher':
      return { component: 'phx-switcher', choices: enumOf(field.schema) ?? [], preset };
    case 'slider':
      return {
        component: 'phx-slider',
        min: numberOf(field.schema, 'minimum') ?? 0,
        max: numberOf(field.schema, 'maximum') ?? 100,
        step: 1,
        unlimited: field.nullable && field.ui.unlimited !== false,
        preset,
      };
    case 'date':
      return { component: 'phx-date-field', preset };
    case 'datetime':
      return { component: 'phx-datetime-field', preset };
    case 'time':
      return { component: 'phx-time-field', preset };
    case 'file':
      return {
        component: 'phx-file-field',
        accept: field.keel.file?.types ?? [],
        maxSize: field.keel.file?.maxBytes ?? null,
        preset,
      };
    case 'list':
      return { component: 'phx-list-field', ...listShapeOf(field), preset };
    case 'code':
      return { component: 'phx-code-editor', preset };
    case 'tags':
      return { component: 'phx-tags-field', preset };
    case 'key_value':
      return { component: 'phx-key-value-field', keyPattern: keyPatternOf(field.schema), preset };
    case 'transfer':
      return {
        component: 'phx-transfer-list',
        choices: field.keel.options ? [] : (enumOf(itemsOf(field).schema) ?? []),
        remote: field.keel.options ?? null,
        preset,
      };
    case 'matrix':
      return {
        component: 'keel-matrix',
        shape: matrixShapeOf(itemsOf(field).schema, field.defs),
        remote: field.keel.options ?? null,
        preset,
      };
    case 'number':
      return {
        component: 'phx-number-field',
        min: numberOf(field.schema, 'minimum'),
        max: numberOf(field.schema, 'maximum'),
        step: 1,
        unlimited: field.nullable && field.ui.unlimited !== false,
        preset,
      };
    case 'object':
      return {
        component: 'keel-object',
        properties: Object.entries(propertiesOf(field.schema)).map(([name, property]) =>
          fieldSchemaOf(name, property, field.defs),
        ),
        required: requiredOf(field.schema),
        preset,
      };
  }
}

type Inferred = Control | 'number' | 'datetime' | 'object';

function inferControl(field: FieldSchema): Inferred {
  if (field.type === 'boolean') {
    return 'toggle';
  }
  if (field.type === 'object' && Object.keys(propertiesOf(field.schema)).length > 0) {
    return 'object';
  }
  if (field.keel.options && field.type === 'array' && itemsOf(field).type === 'string') {
    return 'transfer';
  }
  if (field.keel.options || enumOf(field.schema) !== null) {
    return 'select';
  }
  if (field.type === 'integer' || field.type === 'number') {
    return 'number';
  }
  if (field.type === 'string' && field.schema['format'] === 'date') {
    return 'date';
  }
  if (field.type === 'string' && field.schema['format'] === 'date-time') {
    return 'datetime';
  }
  if (field.type === 'array' && itemsOf(field).type === 'string') {
    return 'tags';
  }
  return 'input';
}

function attrsOf<T extends object>(value: unknown): T {
  return (isObject(value) ? value : {}) as T;
}

function inputType(schema: JsonObject): InputType {
  switch (schema['format']) {
    case 'email':
      return 'email';
    case 'uri':
      return 'url';
    default:
      return 'text';
  }
}

function keyPatternOf(schema: JsonObject): string | null {
  const names = schema['propertyNames'];
  const pattern = isObject(names) ? names['pattern'] : null;
  return typeof pattern === 'string' ? pattern : null;
}

function itemsOf(field: FieldSchema) {
  return resolveSchema(field.schema['items'], field.defs);
}

function listShapeOf(field: FieldSchema): ListShape {
  const items = itemsOf(field).schema;
  const required = requiredOf(items);
  const columns: ListColumn[] = [];
  const blank: JsonObject = {};
  for (const [name, property] of Object.entries(propertiesOf(items))) {
    const resolved = resolveSchema(property, field.defs);
    const column = listColumnOf(name, resolved);
    columns.push(column);
    const initial = initialCellOf(column, resolved, required.includes(name));
    if (initial !== undefined) {
      blank[name] = initial;
    }
  }
  return { columns, blank, maxRows: numberOf(field.schema, 'maxItems') };
}

function listColumnOf(name: string, { schema, type }: ResolvedSchema): ListColumn {
  const listed = enumOf(schema);
  return {
    name,
    choices: listed?.length ? listed : null,
    numeric: type === 'integer' || type === 'number',
    min: numberOf(schema, 'minimum'),
    max: numberOf(schema, 'maximum'),
  };
}

function initialCellOf(column: ListColumn, resolved: ResolvedSchema, required: boolean): unknown {
  if (resolved.schema['default'] !== undefined) {
    return resolved.schema['default'];
  }
  if (!required || resolved.nullable) {
    return undefined;
  }
  if (column.choices !== null) {
    return column.choices[0];
  }
  return resolved.type === 'string' ? '' : undefined;
}
