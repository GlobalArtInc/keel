import type { Terminal } from '@xterm/xterm';

export const PASTE_LINES = 200;
export const PASTE_BYTES = 64 * 1024;

const TITLE_AND_CLIPBOARD_AND_LINKS: readonly number[] = [0, 1, 2, 8, 52];
const COLORS: readonly number[] = [4, 10, 11, 12, 104, 110, 111, 112];
const ALLOWED_PROTOCOLS: readonly string[] = ['http:', 'https:'];
const ESCAPE = String.fromCharCode(27);
const LINE_ENDS: readonly string[] = ['\r', '\n', String.fromCharCode(3), String.fromCharCode(4)];
const CONTROL = /\p{Cc}/gu;
const LONE_SURROGATE = /\p{Cs}/gu;
const REPORT = new RegExp(`^(?:${ESCAPE}(?:\\[[0-?]*[ -/]*[@-~]|O[A-D]))+$`);
const UNSEEN = /((?:[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]|(?! )\p{Zs})+)/u;

export interface PasteSize {
  readonly lines: number;
  readonly bytes: number;
}

export interface PastePart {
  readonly text: string;
  readonly unseen: boolean;
}

export interface PasteLine {
  readonly parts: readonly PastePart[];
  readonly runs: boolean;
}

export function harden(terminal: Terminal): void {
  const { parser } = terminal;
  for (const code of [...TITLE_AND_CLIPBOARD_AND_LINKS, ...COLORS]) {
    parser.registerOscHandler(code, () => true);
  }
  parser.registerDcsHandler({ intermediates: '$', final: 'q' }, () => true);
  parser.registerCsiHandler({ intermediates: '$', final: 'p' }, () => true);
  parser.registerCsiHandler({ prefix: '?', intermediates: '$', final: 'p' }, () => true);
  parser.registerCsiHandler({ prefix: '>', final: 'c' }, () => true);
}

export function openLink(uri: string, view: Pick<Window, 'open'>): boolean {
  let url: URL;
  try {
    url = new URL(uri);
  } catch {
    return false;
  }
  if (!ALLOWED_PROTOCOLS.includes(url.protocol)) {
    return false;
  }
  view.open(url.href, '_blank', 'noopener,noreferrer');
  return true;
}

export function cleanPaste(text: string): string {
  return text
    .replace(/\r\n?/g, '\n')
    .replace(CONTROL, (char) => (char === '\t' || char === '\n' ? char : ''))
    .replace(LONE_SURROGATE, '\uFFFD');
}

export function runsAtOnce(text: string): boolean {
  return /[\r\n]/.test(text);
}

export function pasteSize(text: string): PasteSize {
  return { lines: linesOf(text).length, bytes: new TextEncoder().encode(text).length };
}

export function pasteLines(text: string): PasteLine[] {
  const lines = linesOf(text);
  return lines.map((line, index) => ({
    parts: visibleParts(line),
    runs: index < lines.length - 1 || text.endsWith('\n'),
  }));
}

export function isReport(data: string): boolean {
  return REPORT.test(data);
}

export function needsReview(data: string): boolean {
  return data.length > 1 && data.search(CONTROL) >= 0 && !isReport(data);
}

export function endsLine(data: string): boolean {
  return LINE_ENDS.includes(data.slice(-1));
}

function linesOf(text: string): string[] {
  const lines = text.split('\n');
  if (lines.length > 1 && lines.at(-1) === '') {
    lines.pop();
  }
  return lines;
}

function visibleParts(line: string): PastePart[] {
  return line
    .split(UNSEEN)
    .map((text, index) =>
      index % 2 === 1
        ? { text: Array.from(text, codeOf).join(''), unseen: true }
        : { text, unseen: false },
    )
    .filter((part) => part.text !== '');
}

function codeOf(char: string): string {
  return `<U+${(char.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}>`;
}

export function withControl(data: string): string {
  if (data.length !== 1) {
    return data;
  }
  const code = data.toUpperCase().charCodeAt(0);
  if (code >= 64 && code <= 95) {
    return String.fromCharCode(code - 64);
  }
  if (data === ' ') {
    return String.fromCharCode(0);
  }
  return data === '?' ? String.fromCharCode(127) : data;
}

export type ArrowKey = 'up' | 'down';

export function arrowSequence(key: ArrowKey, application: boolean, control: boolean): string {
  const letter = key === 'up' ? 'A' : 'B';
  if (control) {
    return `${ESCAPE}[1;5${letter}`;
  }
  return `${ESCAPE}${application ? 'O' : '['}${letter}`;
}
