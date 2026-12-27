import type { KeelLogFilter, KeelLogLevel, KeelLogLine } from './log.types';

export const KEEL_LOG_LIMIT = 10_000;
export const KEEL_LOG_LINE_LIMIT = 16_384;

const SOURCE_LIMIT = 64;
const RAW_FACTOR = 4;
const LEVELS: readonly KeelLogLevel[] = ['trace', 'debug', 'info', 'warn', 'error'];
const ESCAPE = String.fromCharCode(27);
const BELL = String.fromCharCode(7);
const ANSI = new RegExp(
  `${ESCAPE}(?:\\[[0-?]*[ -/]*[@-~]|\\][^${BELL}${ESCAPE}]*(?:${BELL}|${ESCAPE}\\\\)?|[ -/]+[0-~]|[@-Z\\\\^_])`,
  'g',
);
const CONTROL = /\p{Cc}/gu;
const HIDDEN = /[\p{Cf}\u2028\u2029]/gu;

export interface LogEntry {
  readonly seq: number;
  readonly at: Date | null;
  readonly source: string | null;
  readonly level: KeelLogLevel | null;
  readonly text: string;
  readonly cut: boolean;
}

export function cleanText(text: string): string {
  return text
    .replace(ANSI, '')
    .replace(CONTROL, (char) => (char === '\t' || char === '\n' ? char : ''))
    .replace(HIDDEN, spelledOut);
}

export function entryOf(line: KeelLogLine, seq: number): LogEntry {
  const raw = String(line.text ?? '');
  const text = cleanText(raw.slice(0, KEEL_LOG_LINE_LIMIT * RAW_FACTOR));
  const cut = text.length > KEEL_LOG_LINE_LIMIT || raw.length > KEEL_LOG_LINE_LIMIT * RAW_FACTOR;
  const source = line.source ? kept(line.source, cleanText(line.source), SOURCE_LIMIT) : '';
  const level = line.level ?? null;
  return {
    seq,
    at: timeOf(line.time),
    source: source === '' ? null : source,
    level: level !== null && LEVELS.includes(level) ? level : null,
    text: kept(raw, text, KEEL_LOG_LINE_LIMIT),
    cut,
  };
}

function kept(raw: string, cleaned: string, limit: number): string {
  const text = cleaned.slice(0, limit);
  return raw.length > limit || cleaned.length > limit ? ownCopy(text) : text;
}

function ownCopy(text: string): string {
  return JSON.parse(JSON.stringify(text)) as string;
}

function spelledOut(char: string): string {
  const code = char.codePointAt(0) ?? 0;
  return `<U+${code.toString(16).toUpperCase().padStart(4, '0')}>`;
}

export function passes(entry: LogEntry, filter: KeelLogFilter): boolean {
  if (filter === 'all') {
    return true;
  }
  return entry.level === 'error' || (filter === 'warn' && entry.level === 'warn');
}

export function indexOfSeq(entries: readonly LogEntry[], seq: number): number {
  let low = 0;
  let high = entries.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (entries[middle].seq < seq) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
}

export function indexAt(offsets: Float64Array, top: number): number {
  let low = 0;
  let high = offsets.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (offsets[middle + 1] <= top) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
}

function timeOf(value: KeelLogLine['time']): Date | null {
  if (value === null || value === undefined || value === '') {
    return null;
  }
  const date = value instanceof Date ? value : new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}
