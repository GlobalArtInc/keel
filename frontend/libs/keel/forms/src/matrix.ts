import type { FieldError, UiAttrs } from '@globalart/keel/meta';
import { isObject, propertiesOf, resolveSchema, type JsonObject } from './schema';

export const MATRIX_FILTER_ROWS = 200;

export interface MatrixColumn {
  name: string;
  implies: string[];
}

export interface MatrixShape {
  key: string;
  columns: MatrixColumn[];
}

export type MatrixRow = Record<string, unknown>;

export interface MatrixRowFinding {
  column: string | null;
  finding: FieldError;
}

export interface MatrixFindings {
  rows: Map<string, MatrixRowFinding[]>;
  rest: FieldError[];
}

export function matrixShapeOf(items: JsonObject, defs: JsonObject): MatrixShape {
  let key = '';
  const columns: MatrixColumn[] = [];
  for (const [name, property] of Object.entries(propertiesOf(items))) {
    const resolved = resolveSchema(property, defs);
    const ui = isObject(resolved.schema['x-ui']) ? (resolved.schema['x-ui'] as UiAttrs) : {};
    if (ui.key === true) {
      key = name;
    } else if (resolved.type === 'boolean') {
      const implies = Array.isArray(ui.implies)
        ? ui.implies.filter((target): target is string => typeof target === 'string')
        : [];
      columns.push({ name, implies });
    }
  }
  return { key, columns };
}

export function rowsOf(value: unknown, shape: MatrixShape): MatrixRow[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter(
    (row): row is MatrixRow => isObject(row) && typeof row[shape.key] === 'string',
  );
}

export function hasBox(row: MatrixRow, shape: MatrixShape): boolean {
  return shape.columns.some((column) => row[column.name] === true);
}

export function submittedRows(value: unknown, shape: MatrixShape): MatrixRow[] {
  return rowsOf(value, shape).filter((row) => hasBox(row, shape));
}

export function splitFindings(
  findings: readonly FieldError[],
  field: string,
  submitted: readonly MatrixRow[],
  key: string,
): MatrixFindings {
  const rows = new Map<string, MatrixRowFinding[]>();
  const rest: FieldError[] = [];
  const path = new RegExp(`^${field}\\[(\\d+)\\](?:\\.(.+))?$`);
  for (const finding of findings) {
    const found = path.exec(finding.path);
    const rowKey = found === null ? undefined : submitted[Number(found[1])]?.[key];
    if (found === null || typeof rowKey !== 'string') {
      rest.push(finding);
      continue;
    }
    const held = rows.get(rowKey) ?? [];
    held.push({ column: found[2] ?? null, finding });
    rows.set(rowKey, held);
  }
  return { rows, rest };
}
