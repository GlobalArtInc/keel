export const KEEL_DIFF_SIZE_LIMIT = 256 * 1024;
export const KEEL_DIFF_EDIT_LIMIT = 3000;
export const KEEL_DIFF_ROW_LIMIT = 5000;
export const DIFF_CONTEXT = 3;

export type DiffKind = 'same' | 'add' | 'del';

export interface DiffLine {
  readonly kind: DiffKind;
  readonly text: string;
  readonly line: number | null;
}

export interface DiffResult {
  readonly status: 'compared' | 'too-large' | 'too-different';
  readonly lines: readonly DiffLine[];
  readonly changed: boolean;
  readonly endings: boolean;
  readonly visited: number;
}

interface Script {
  readonly steps: DiffKind[] | null;
  readonly visited: number;
}

export function splitLines(text: string): string[] {
  if (text === '') {
    return [];
  }
  const lines = text.split(/\r?\n/);
  if (lines.at(-1) === '') {
    lines.pop();
  }
  return lines;
}

export function compare(before: string, after: string): DiffResult {
  if (sizeOf(before) > KEEL_DIFF_SIZE_LIMIT || sizeOf(after) > KEEL_DIFF_SIZE_LIMIT) {
    return whole('too-large', after, before !== after);
  }
  const a = splitLines(before);
  const b = splitLines(after);
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) {
    head += 1;
  }
  let tail = 0;
  while (
    tail < a.length - head &&
    tail < b.length - head &&
    a[a.length - 1 - tail] === b[b.length - 1 - tail]
  ) {
    tail += 1;
  }
  const middle = myers(a.slice(head, a.length - tail), b.slice(head, b.length - tail));
  if (middle.steps === null) {
    return whole('too-different', after, true, middle.visited);
  }
  const steps: DiffKind[] = [
    ...new Array<DiffKind>(head).fill('same'),
    ...middle.steps,
    ...new Array<DiffKind>(tail).fill('same'),
  ];
  let from = 0;
  let to = 0;
  const lines = steps.map((kind): DiffLine => {
    if (kind === 'del') {
      from += 1;
      return { kind, text: a[from - 1], line: null };
    }
    from += kind === 'same' ? 1 : 0;
    to += 1;
    return { kind, text: b[to - 1], line: to };
  });
  const changed = middle.steps.some((kind) => kind !== 'same');
  const endings = !changed && before !== after;
  return { status: 'compared', lines, changed, endings, visited: middle.visited };
}

function sizeOf(text: string): number {
  return text.length > KEEL_DIFF_SIZE_LIMIT ? text.length : new Blob([text]).size;
}

function whole(
  status: 'too-large' | 'too-different',
  after: string,
  changed: boolean,
  visited = 0,
): DiffResult {
  const lines = splitLines(after).map((text, index): DiffLine => ({
    kind: 'same',
    text,
    line: index + 1,
  }));
  return { status, lines, changed, endings: false, visited };
}

function myers(a: readonly string[], b: readonly string[]): Script {
  if (a.length === 0 || b.length === 0) {
    const steps = [
      ...new Array<DiffKind>(a.length).fill('del'),
      ...new Array<DiffKind>(b.length).fill('add'),
    ];
    return { steps, visited: 0 };
  }
  if (Math.abs(a.length - b.length) > KEEL_DIFF_EDIT_LIMIT) {
    return { steps: null, visited: 0 };
  }
  const ids = new Map<string, number>();
  const intern = (line: string): number => {
    let id = ids.get(line);
    if (id === undefined) {
      id = ids.size;
      ids.set(line, id);
    }
    return id;
  };
  const left = Int32Array.from(a, intern);
  const right = Int32Array.from(b, intern);
  const limit = Math.min(left.length + right.length, KEEL_DIFF_EDIT_LIMIT);
  const offset = limit + 1;
  const reach = new Int32Array(2 * limit + 3);
  const trace: Int32Array[] = [];
  let visited = 0;
  for (let edits = 0; edits <= limit; edits += 1) {
    for (let diagonal = -edits; diagonal <= edits; diagonal += 2) {
      const down =
        diagonal === -edits ||
        (diagonal !== edits && reach[offset + diagonal - 1] < reach[offset + diagonal + 1]);
      let x = down ? reach[offset + diagonal + 1] : reach[offset + diagonal - 1] + 1;
      let y = x - diagonal;
      const start = x;
      while (x < left.length && y < right.length && left[x] === right[y]) {
        x += 1;
        y += 1;
      }
      reach[offset + diagonal] = x;
      visited += x - start + 1;
      if (x >= left.length && y >= right.length) {
        return { steps: backtrack(trace, left.length, right.length), visited };
      }
    }
    trace.push(reach.slice(offset - edits, offset + edits + 1));
  }
  return { steps: null, visited };
}

function backtrack(trace: readonly Int32Array[], width: number, height: number): DiffKind[] {
  const steps: DiffKind[] = [];
  let x = width;
  let y = height;
  for (let edits = trace.length; edits > 0; edits -= 1) {
    const reach = trace[edits - 1];
    const at = (diagonal: number): number => reach[diagonal + edits - 1];
    const diagonal = x - y;
    const down = diagonal === -edits || (diagonal !== edits && at(diagonal - 1) < at(diagonal + 1));
    const previous = down ? diagonal + 1 : diagonal - 1;
    const fromX = at(previous);
    const fromY = fromX - previous;
    const midX = down ? fromX : fromX + 1;
    while (x > midX) {
      steps.push('same');
      x -= 1;
      y -= 1;
    }
    steps.push(down ? 'add' : 'del');
    x = fromX;
    y = fromY;
  }
  while (x > 0) {
    steps.push('same');
    x -= 1;
  }
  return removalsFirst(steps.reverse());
}

function removalsFirst(steps: readonly DiffKind[]): DiffKind[] {
  const ordered: DiffKind[] = [];
  let added = 0;
  const settle = (): void => {
    for (; added > 0; added -= 1) {
      ordered.push('add');
    }
  };
  for (const step of steps) {
    if (step === 'add') {
      added += 1;
      continue;
    }
    if (step === 'same') {
      settle();
    }
    ordered.push(step);
  }
  settle();
  return ordered;
}
