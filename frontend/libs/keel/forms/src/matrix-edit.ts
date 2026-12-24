import { isObject } from './schema';
import { hasBox, type MatrixRow, type MatrixShape } from './matrix';

export function boxesOf(row: MatrixRow | undefined, shape: MatrixShape): Record<string, boolean> {
  return Object.fromEntries(
    shape.columns.map((column) => [column.name, row?.[column.name] === true]),
  );
}

function reach(shape: MatrixShape, from: string): Set<string> {
  const implies = new Map(shape.columns.map((column) => [column.name, column.implies]));
  const reached = new Set<string>();
  const pending = [...(implies.get(from) ?? [])];
  for (let name = pending.pop(); name !== undefined; name = pending.pop()) {
    if (!reached.has(name) && name !== from) {
      reached.add(name);
      pending.push(...(implies.get(name) ?? []));
    }
  }
  return reached;
}

export function setBox(
  value: unknown,
  shape: MatrixShape,
  rowKey: string,
  column: string,
  checked: boolean,
  locked: readonly string[],
): MatrixRow[] {
  const rows = Array.isArray(value) ? [...value] : [];
  if (locked.includes(column) || !shape.columns.some((candidate) => candidate.name === column)) {
    return rows;
  }
  const at = rows.findIndex((row) => isObject(row) && row[shape.key] === rowKey);
  const held = at < 0 ? undefined : (rows[at] as MatrixRow);
  const boxes = boxesOf(held, shape);
  const moved = checked
    ? reach(shape, column)
    : new Set(
        shape.columns
          .filter((candidate) => reach(shape, candidate.name).has(column))
          .map((candidate) => candidate.name),
      );
  boxes[column] = checked;
  for (const name of moved) {
    if (!locked.includes(name)) {
      boxes[name] = checked;
    }
  }
  const next: MatrixRow = { ...held, [shape.key]: rowKey, ...boxes };
  if (!hasBox(next, shape)) {
    if (at >= 0) {
      rows.splice(at, 1);
    }
  } else if (at >= 0) {
    rows[at] = next;
  } else {
    rows.push(next);
  }
  return rows;
}
