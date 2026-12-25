import type { Terminal } from '@xterm/xterm';

const TITLE_AND_CLIPBOARD_AND_LINKS: readonly number[] = [0, 1, 2, 8, 52];
const ALLOWED_PROTOCOLS: readonly string[] = ['http:', 'https:'];
const ESCAPE = String.fromCharCode(27);
const CONTROL = /\p{Cc}/gu;

export function harden(terminal: Terminal): void {
  for (const code of TITLE_AND_CLIPBOARD_AND_LINKS) {
    terminal.parser.registerOscHandler(code, () => true);
  }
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
  return text.replace(CONTROL, (char) =>
    char === '\t' || char === '\n' || char === '\r' ? char : '',
  );
}

export function pastedLines(text: string): string[] {
  const lines = text.split(/\r\n|\r|\n/);
  if (lines.length > 1 && lines.at(-1) === '') {
    lines.pop();
  }
  return lines;
}

export function runsAtOnce(text: string): boolean {
  return /[\r\n]/.test(text);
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
