import type { Action, Descriptor, Kind } from '@globalart/keel/meta';
import { defsOf, isObject, propertiesOf, resolveSchema } from '@globalart/keel/forms';
import type { ScreenTarget } from './navigation';

export const SELECTED_TOKEN = '$selected';
export const SELECTED_STATE = 'keelSelected';
export const ADDRESS_KEYS = 100;
export const ADDRESS_LENGTH = 8000;

const HOLDING_KINDS: readonly Kind[] = ['form', 'upload', 'wizard'];

export interface PassedSelection {
  fields: string[];
  keys: string[] | null;
  params: Record<string, unknown>;
}

export function selectedFieldsOf(action: Action): string[] {
  return Object.entries(action.params ?? {})
    .filter(([, value]) => value === SELECTED_TOKEN)
    .map(([name]) => name);
}

export function selectionTarget(
  screen: string,
  params: Record<string, unknown>,
  fields: readonly string[],
  keys: readonly string[],
): ScreenTarget {
  const rest = without(params, fields);
  rest[SELECTED_TOKEN] = [...fields];
  const encoded = JSON.stringify(keys);
  if (keys.length <= ADDRESS_KEYS && encodeURIComponent(encoded).length <= ADDRESS_LENGTH) {
    for (const field of fields) {
      rest[field] = encoded;
    }
    return { screen, params: rest };
  }
  return { screen, params: rest, state: { [SELECTED_STATE]: { screen, keys: [...keys] } } };
}

export function passedSelection(
  screen: string,
  descriptor: Descriptor,
  params: Record<string, unknown>,
  state: unknown,
): PassedSelection {
  if (!Object.hasOwn(params, SELECTED_TOKEN)) {
    return { fields: [], keys: null, params };
  }
  const fields = [params[SELECTED_TOKEN]]
    .flat()
    .filter((name): name is string => typeof name === 'string');
  const rest = without(params, [SELECTED_TOKEN, ...fields]);
  if (fields.length === 0 || !fields.every((field) => takesKeys(descriptor, field))) {
    return { fields: [], keys: null, params: rest };
  }
  const keys = keysOf(parsed(params[fields[0]])) ?? keysFrom(state, screen);
  return { fields, keys, params: rest };
}

export function holdingSelection(
  descriptor: Descriptor,
  fields: readonly string[],
  keys: readonly string[],
): Descriptor {
  const { ui, params } = descriptor;
  if (!ui || !isObject(params)) {
    return descriptor;
  }
  const declared = propertiesOf(params);
  const properties = { ...declared };
  const conditions = { ...ui.fields };
  for (const field of fields) {
    const property = declared[field];
    if (isObject(property)) {
      properties[field] = { ...property, default: [...keys] };
      conditions[field] = { ...conditions[field], readonly_if: { and: [] } };
    }
  }
  return { ...descriptor, params: { ...params, properties }, ui: { ...ui, fields: conditions } };
}

function takesKeys({ kind, key, ui, params }: Descriptor, field: string): boolean {
  const properties = propertiesOf(params);
  if (!HOLDING_KINDS.includes(kind) || !ui || field === key) {
    return false;
  }
  const pages = ui.pages ?? [];
  const placed = pages.length === 0 || pages.some((page) => page.fields?.includes(field));
  if (!placed || !Object.hasOwn(properties, field)) {
    return false;
  }
  const defs = defsOf(params);
  const list = resolveSchema(properties[field], defs);
  return list.type === 'array' && resolveSchema(list.schema['items'], defs).type === 'string';
}

function without(
  params: Record<string, unknown>,
  names: readonly string[],
): Record<string, unknown> {
  return Object.fromEntries(Object.entries(params).filter(([name]) => !names.includes(name)));
}

function parsed(value: unknown): unknown {
  if (typeof value !== 'string') {
    return null;
  }
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

function keysOf(value: unknown): string[] | null {
  return Array.isArray(value) &&
    value.length > 0 &&
    value.every((key): key is string => typeof key === 'string')
    ? value
    : null;
}

function keysFrom(state: unknown, screen: string): string[] | null {
  const held = isObject(state) ? state[SELECTED_STATE] : null;
  return isObject(held) && held['screen'] === screen ? keysOf(held['keys']) : null;
}
