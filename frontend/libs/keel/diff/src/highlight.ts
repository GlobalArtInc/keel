export type TokenKind = 'plain' | 'key' | 'value' | 'comment';

export interface Token {
  readonly kind: TokenKind;
  readonly text: string;
}

const KEY =
  /^(\s*(?:- +)*)("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|(?:[^\s:'"#[\]{}-]|-(?! ))(?:[^:]|:(?!\s|$))*)(:)(?=\s|$)(.*)$/;
const ITEM = /^(\s*(?:-(?: +|$))*)(.*)$/;
const OPENERS = ' \t:-[{,';

export function highlightYaml(line: string): Token[] {
  const comment = commentStart(line);
  const body = comment < 0 ? line : line.slice(0, comment);
  const tokens: Token[] = [];
  const push = (kind: TokenKind, text: string): void => {
    if (text !== '') {
      tokens.push({ kind, text });
    }
  };
  const value = (text: string): void => {
    const trimmed = text.trim();
    if (trimmed === '') {
      push('plain', text);
      return;
    }
    const start = text.indexOf(trimmed);
    push('plain', text.slice(0, start));
    push('value', trimmed);
    push('plain', text.slice(start + trimmed.length));
  };
  const keyed = KEY.exec(body);
  if (keyed !== null) {
    push('plain', keyed[1]);
    push('key', keyed[2]);
    push('plain', keyed[3]);
    value(keyed[4]);
  } else {
    const item = ITEM.exec(body);
    push('plain', item?.[1] ?? '');
    value(item?.[2] ?? body);
  }
  if (comment >= 0) {
    push('comment', line.slice(comment));
  }
  return tokens;
}

function commentStart(line: string): number {
  let quote = '';
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    const previous = index === 0 ? ' ' : line[index - 1];
    if (quote !== '') {
      if (char === '\\' && quote === '"') {
        index += 1;
      } else if (char === quote) {
        quote = '';
      }
    } else if ((char === '"' || char === "'") && OPENERS.includes(previous)) {
      quote = char;
    } else if (char === '#' && /\s/.test(previous)) {
      return index;
    }
  }
  return -1;
}
