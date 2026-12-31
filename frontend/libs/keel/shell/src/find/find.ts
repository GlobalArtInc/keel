export const FIND_OPEN_KEY = 'keel.shell.find.open';
export const FIND_PLACEHOLDER_KEY = 'keel.shell.find.placeholder';
export const FIND_TABS_KEY = 'keel.shell.find.tabs';
export const FIND_CLOSED_KEY = 'keel.shell.find.closed';
export const FIND_SECTIONS_KEY = 'keel.shell.find.sections';
export const FIND_ACTIONS_KEY = 'keel.shell.find.actions';
export const FIND_GO_KEY = 'keel.shell.find.go';
export const FIND_FIELD_KEY = 'keel.shell.find.field';
export const FIND_IGNORE = 'keel-terminal, .xterm, phx-code-editor, .cm-editor';

const APPLE = /Mac|iPhone|iPad|iPod/;
const PLACE_SEPARATOR = ', ';

export type FindRun = (newTab: boolean) => void;

export function isFindRun(value: unknown): value is FindRun {
  return typeof value === 'function';
}

export function findShortcut(platform: string): string {
  return APPLE.test(platform) ? '⌘K' : 'Ctrl+K';
}

export function placeOf(parts: readonly (string | null | undefined)[]): string | undefined {
  const named = parts.filter((part): part is string => typeof part === 'string' && part !== '');
  return named.length === 0 ? undefined : named.join(PLACE_SEPARATOR);
}
