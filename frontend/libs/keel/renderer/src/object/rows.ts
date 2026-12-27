import {
  defsOf,
  isObject,
  propertiesOf,
  resolveSchema,
  type JsonObject,
} from '@globalart/keel/forms';
import { entityPrefix, type Descriptor } from '@globalart/keel/meta';
import { isTaskTitle } from '../columns';

export type ObjectValue =
  | { kind: 'empty' }
  | { kind: 'text'; text: string }
  | { kind: 'enum'; value: string; labelKey: string }
  | { kind: 'boolean'; value: boolean }
  | { kind: 'datetime'; value: string }
  | { kind: 'list'; items: string[] }
  | { kind: 'json'; text: string };

export interface ObjectRow {
  path: string;
  labelKey: string;
  columnKey: string;
  value: ObjectValue;
  meter: number | null;
  tone: string | null;
}

const DATE_TIME = 'date-time';

export function objectRows(descriptor: Descriptor, data: unknown): ObjectRow[] {
  const result = isObject(descriptor.result) ? descriptor.result : {};
  const rows: ObjectRow[] = [];
  collect(result, defsOf(result), data, '', entityPrefix(descriptor.name), rows);
  return rows;
}

function collect(
  schema: JsonObject,
  defs: JsonObject,
  data: unknown,
  path: string,
  prefix: string,
  rows: ObjectRow[],
): void {
  const source = isObject(data) ? data : {};
  const properties = propertiesOf(schema);
  const companions = companionsOf(properties);
  for (const [name, property] of Object.entries(properties)) {
    if (companions.has(name)) {
      continue;
    }
    const value = source[name];
    if (isTaskTitle(value) && Object.keys(value).length === 2) {
      continue;
    }
    const nested = path === '' ? name : `${path}.${name}`;
    const resolved = resolveSchema(property, defs);
    const nestedProperties = propertiesOf(resolved.schema);
    if (resolved.type === 'object' && Object.keys(nestedProperties).length > 0) {
      if (value !== null && value !== undefined) {
        collect(resolved.schema, defs, value, nested, prefix, rows);
      }
      continue;
    }
    const shown = valueOf(resolved.schema, value, `${prefix}.${nested}`);
    rows.push({
      path: nested,
      labelKey: `${prefix}.${nested}`,
      columnKey: `${prefix}.column.${nested}`,
      value: shown,
      meter: meterOf(property, resolved.schema, source),
      tone: shown.kind === 'empty' ? null : toneOf(property, resolved.schema, source),
    });
  }
}

function uiOf(property: unknown, resolved: JsonObject): JsonObject {
  const own = isObject(property) ? property['x-ui'] : undefined;
  const found = isObject(own) ? own : resolved['x-ui'];
  return isObject(found) ? found : {};
}

function companionsOf(properties: JsonObject): Set<string> {
  const names = new Set<string>();
  for (const property of Object.values(properties)) {
    const ui = uiOf(property, isObject(property) ? property : {});
    for (const key of ['meter', 'badge']) {
      const name = ui[key];
      if (typeof name === 'string' && Object.hasOwn(properties, name)) {
        names.add(name);
      }
    }
  }
  return names;
}

function meterOf(property: unknown, resolved: JsonObject, source: JsonObject): number | null {
  const name = uiOf(property, resolved)['meter'];
  const share = typeof name === 'string' ? source[name] : null;
  return typeof share === 'number' && Number.isFinite(share)
    ? Math.min(1, Math.max(0, share))
    : null;
}

function toneOf(property: unknown, resolved: JsonObject, source: JsonObject): string | null {
  const name = uiOf(property, resolved)['badge'];
  if (typeof name !== 'string') {
    return null;
  }
  const tone = source[name];
  return typeof tone === 'string' && tone !== '' ? tone : 'neutral';
}

function valueOf(schema: JsonObject, value: unknown, labelPrefix: string): ObjectValue {
  if (value === null || value === undefined || isBlank(value)) {
    return { kind: 'empty' };
  }
  const listed = schema['enum'];
  if (typeof value === 'string' && Array.isArray(listed) && listed.includes(value)) {
    return { kind: 'enum', value, labelKey: `${labelPrefix}.${value}` };
  }
  if (typeof value === 'boolean') {
    return { kind: 'boolean', value };
  }
  if (typeof value === 'string') {
    const format = schema['format'];
    if (format === DATE_TIME) {
      return { kind: 'datetime', value };
    }
    return { kind: 'text', text: value };
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    return { kind: 'text', text: String(value) };
  }
  if (Array.isArray(value) && value.every(isScalar)) {
    return { kind: 'list', items: value.map(String) };
  }
  return { kind: 'json', text: JSON.stringify(value) };
}

function isBlank(value: unknown): boolean {
  if (Array.isArray(value)) {
    return value.length === 0;
  }
  return isObject(value) && Object.keys(value).length === 0;
}

function isScalar(value: unknown): value is string | number | boolean {
  return typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean';
}
