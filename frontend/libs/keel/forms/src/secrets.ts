import type { KeelAttrs, UiAttrs } from '@globalart/keel/meta';
import { DEFS_PREFIX, isObject, type JsonObject } from './schema';

const BRANCHES = ['anyOf', 'oneOf', 'allOf'];

function shapesOf(
  property: unknown,
  defs: JsonObject,
  seen: ReadonlySet<string> = new Set(),
): JsonObject[] {
  if (!isObject(property)) {
    return [];
  }
  const shapes = [property];
  const reference = property['$ref'];
  if (typeof reference === 'string' && reference.startsWith(DEFS_PREFIX) && !seen.has(reference)) {
    const target = defs[reference.slice(DEFS_PREFIX.length)];
    shapes.push(...shapesOf(target, defs, new Set([...seen, reference])));
  }
  for (const keyword of BRANCHES) {
    const branches = property[keyword];
    if (Array.isArray(branches)) {
      shapes.push(...branches.flatMap((branch) => shapesOf(branch, defs, seen)));
    }
  }
  return shapes;
}

function isSecret(shape: JsonObject): boolean {
  const keel = shape['x-keel'] as KeelAttrs | undefined;
  const ui = shape['x-ui'] as UiAttrs | undefined;
  return keel?.secret === true || ui?.control === 'password';
}

function memberOf(shape: JsonObject, name: string): unknown {
  const properties = shape['properties'];
  return isObject(properties) && Object.hasOwn(properties, name)
    ? properties[name]
    : shape['additionalProperties'];
}

function openValue(value: unknown, properties: readonly unknown[], defs: JsonObject): unknown {
  const shapes = properties.flatMap((property) => shapesOf(property, defs));
  if (shapes.some(isSecret)) {
    return undefined;
  }
  if (Array.isArray(value)) {
    const items = shapes.flatMap((shape) => [
      shape['items'],
      ...(Array.isArray(shape['prefixItems']) ? shape['prefixItems'] : []),
    ]);
    return value.map((item) => openValue(item, items, defs)).filter((item) => item !== undefined);
  }
  return isObject(value)
    ? Object.fromEntries(
        Object.entries(value)
          .map(([name, held]) => [
            name,
            openValue(
              held,
              shapes.map((shape) => memberOf(shape, name)),
              defs,
            ),
          ])
          .filter(([, held]) => held !== undefined),
      )
    : value;
}

export function withoutSecrets(
  body: Record<string, unknown>,
  schema: JsonObject,
  defs: JsonObject,
): Record<string, unknown> {
  const open = openValue(body, [schema], defs);
  return isObject(open) ? open : {};
}
