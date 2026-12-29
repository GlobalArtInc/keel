import type { FieldError } from '@globalart/keel/meta';
import { mapControl, type FieldSchema } from './mapping';
import { isObject, type JsonObject } from './schema';

export interface ObjectFindings {
  parts: Map<string, FieldError[]>;
  own: FieldError[];
}

const PROPERTY = /^[^.[]*/;

export function defaultOf(shape: Pick<FieldSchema, 'schema' | 'type'>): unknown {
  if (shape.schema['default'] !== undefined) {
    return shape.schema['default'];
  }
  switch (shape.type) {
    case 'boolean':
      return false;
    case 'array':
      return [];
    case 'object':
      return {};
    default:
      return null;
  }
}

export function propertyValue(value: unknown, name: string): unknown {
  return isObject(value) && Object.hasOwn(value, name) ? value[name] : undefined;
}

export function isBlankObject(value: unknown, properties: readonly FieldSchema[]): boolean {
  if (!isObject(value)) {
    return isEmptyProperty(value);
  }
  return properties.every((property) =>
    isUnsetProperty(propertyValue(value, property.name), property),
  );
}

export function wireObject(value: unknown, properties: readonly FieldSchema[]): unknown {
  if (!isObject(value)) {
    return value;
  }
  const wire: JsonObject = {};
  for (const property of properties) {
    const sent = wireProperty(propertyValue(value, property.name), property);
    if (sent !== undefined) {
      wire[property.name] = sent;
    }
  }
  return wire;
}

export function dropSecretProperties(value: unknown, properties: readonly FieldSchema[]): unknown {
  if (!isObject(value)) {
    return value;
  }
  const kept: JsonObject = { ...value };
  for (const property of properties) {
    if (!Object.hasOwn(kept, property.name)) {
      continue;
    }
    const nested = nestedOf(property);
    if (isSecretProperty(property)) {
      delete kept[property.name];
    } else if (nested !== null) {
      kept[property.name] = dropSecretProperties(kept[property.name], nested);
    }
  }
  return kept;
}

export function splitObjectFindings(
  findings: readonly FieldError[],
  field: string,
  properties: readonly string[],
): ObjectFindings {
  const parts = new Map<string, FieldError[]>();
  const own: FieldError[] = [];
  const prefix = `${field}.`;
  for (const finding of findings) {
    const property = finding.path.startsWith(prefix)
      ? PROPERTY.exec(finding.path.slice(prefix.length))?.[0]
      : undefined;
    if (property === undefined || !properties.includes(property)) {
      own.push(finding);
      continue;
    }
    parts.set(property, [...(parts.get(property) ?? []), finding]);
  }
  return { parts, own };
}

function isEmptyProperty(value: unknown): boolean {
  return (
    value === null ||
    value === undefined ||
    value === '' ||
    (Array.isArray(value) && value.length === 0) ||
    (isObject(value) && Object.keys(value).length === 0)
  );
}

function isSecretProperty(property: FieldSchema): boolean {
  return property.keel.secret === true || property.ui.control === 'password';
}

function nestedOf(property: FieldSchema): readonly FieldSchema[] | null {
  const mapping = mapControl(property);
  return mapping.component === 'keel-object' ? mapping.properties : null;
}

function isUnsetProperty(value: unknown, property: FieldSchema): boolean {
  if (isEmptyProperty(value)) {
    return true;
  }
  const nested = nestedOf(property);
  if (nested !== null) {
    return isBlankObject(value, nested);
  }
  const initial = property.schema['default'] ?? (property.type === 'boolean' ? false : undefined);
  return initial !== undefined && JSON.stringify(value) === JSON.stringify(initial);
}

function wireProperty(value: unknown, property: FieldSchema): unknown {
  const absent = property.nullable && !isSecretProperty(property) ? null : undefined;
  const nested = nestedOf(property);
  if (
    isEmptyProperty(value) ||
    (nested !== null && property.nullable && isBlankObject(value, nested))
  ) {
    return absent;
  }
  if (nested === null) {
    return value;
  }
  const wire = wireObject(value, nested);
  return isEmptyProperty(wire) ? absent : wire;
}
