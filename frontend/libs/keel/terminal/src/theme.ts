import type { ITheme } from '@xterm/xterm';

const VARIABLES: Partial<Record<keyof ITheme, string>> = {
  background: '--keel-term-bg',
  foreground: '--keel-term-fg',
  cursor: '--keel-term-fg',
  cursorAccent: '--keel-term-bg',
  selectionBackground: '--keel-term-selection',
  black: '--keel-term-black',
  red: '--keel-term-red',
  green: '--keel-term-green',
  yellow: '--keel-term-yellow',
  blue: '--keel-term-blue',
  magenta: '--keel-term-magenta',
  cyan: '--keel-term-cyan',
  white: '--keel-term-white',
  brightBlack: '--keel-term-muted',
  brightRed: '--keel-term-red',
  brightGreen: '--keel-term-green',
  brightYellow: '--keel-term-yellow',
  brightBlue: '--keel-term-blue',
  brightMagenta: '--keel-term-magenta',
  brightCyan: '--keel-term-cyan',
  brightWhite: '--keel-term-fg',
};

export function readTheme(host: HTMLElement): ITheme {
  const document = host.ownerDocument;
  const view = document.defaultView;
  if (view === null) {
    return {};
  }
  const probe = document.createElement('span');
  host.appendChild(probe);
  const colors = new Map<string, string>();
  for (const variable of new Set(Object.values(VARIABLES))) {
    probe.style.color = '';
    probe.style.color = `var(${variable})`;
    if (view.getComputedStyle(host).getPropertyValue(variable) !== '') {
      colors.set(variable, view.getComputedStyle(probe).color);
    }
  }
  probe.remove();
  if (colors.size === 0) {
    return {};
  }
  const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  if (context === null) {
    return {};
  }
  const hex = (color: string): string => {
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = color;
    context.fillRect(0, 0, 1, 1);
    const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
    return `#${[red, green, blue].map((part) => part.toString(16).padStart(2, '0')).join('')}`;
  };
  return Object.fromEntries(
    Object.entries(VARIABLES).flatMap(([name, variable]) => {
      const color = colors.get(variable);
      return color === undefined ? [] : [[name, hex(color)]];
    }),
  );
}
