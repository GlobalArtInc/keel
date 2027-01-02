import { entityPrefix, type Descriptor, type KeelAttrs } from '@globalart/keel/meta';
import { defsOf, isObject, propertiesOf, resolveSchema, type JsonObject } from './schema';

export interface OnceRow {
  path: string;
  labelKey: string;
  value: string;
}

const DECLARED_DEPTH = 8;

export function declaresOnce(descriptor: Descriptor): boolean {
  const result = isObject(descriptor.result) ? descriptor.result : {};
  return holdsOnce(result, defsOf(result), 0);
}

export function onceOf(descriptor: Descriptor, data: unknown): OnceRow[] {
  const result = isObject(descriptor.result) ? descriptor.result : {};
  const rows: OnceRow[] = [];
  collect(result, defsOf(result), data, '', entityPrefix(descriptor.name), rows);
  return rows;
}

function collect(
  schema: JsonObject,
  defs: JsonObject,
  data: unknown,
  path: string,
  prefix: string,
  rows: OnceRow[],
): void {
  if (!isObject(data)) {
    return;
  }
  for (const [name, property] of Object.entries(propertiesOf(schema))) {
    const value = data[name];
    if (value === null || value === undefined) {
      continue;
    }
    const resolved = resolveSchema(property, defs);
    const attrs = resolved.schema['x-keel'];
    const nested = path === '' ? name : `${path}.${name}`;
    if (isObject(attrs) && (attrs as KeelAttrs).once === true) {
      rows.push({ path: nested, labelKey: `${prefix}.${nested}`, value: textOf(value) });
    } else if (resolved.type === 'object') {
      collect(resolved.schema, defs, value, nested, prefix, rows);
    }
  }
}

function holdsOnce(schema: JsonObject, defs: JsonObject, depth: number): boolean {
  return (
    depth <= DECLARED_DEPTH &&
    Object.values(propertiesOf(schema)).some((property) => {
      const resolved = resolveSchema(property, defs);
      const attrs = resolved.schema['x-keel'];
      if (isObject(attrs) && (attrs as KeelAttrs).once === true) {
        return true;
      }
      return resolved.type === 'object' && holdsOnce(resolved.schema, defs, depth + 1);
    })
  );
}

function textOf(value: unknown): string {
  return typeof value === 'string' ? value : JSON.stringify(value);
}
