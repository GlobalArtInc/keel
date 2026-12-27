import { InjectionToken } from '@angular/core';
import type { FitAddon } from '@xterm/addon-fit';
import type { SearchAddon } from '@xterm/addon-search';
import type { WebLinksAddon } from '@xterm/addon-web-links';
import type { ITerminalOptions, Terminal } from '@xterm/xterm';

export interface KeelTerminalEngine {
  terminal(options: ITerminalOptions): Terminal;
  fit(): FitAddon;
  search(): SearchAddon;
  links(open: (uri: string) => void): WebLinksAddon;
}

export type KeelTerminalLoader = () => Promise<KeelTerminalEngine>;

export async function loadTerminalEngine(): Promise<KeelTerminalEngine> {
  const [xterm, fit, search, links] = await Promise.all([
    import('@xterm/xterm'),
    import('@xterm/addon-fit'),
    import('@xterm/addon-search'),
    import('@xterm/addon-web-links'),
  ]);
  return {
    terminal: (options) => new xterm.Terminal(options),
    fit: () => new fit.FitAddon(),
    search: () => new search.SearchAddon(),
    links: (open) => new links.WebLinksAddon((_event, uri) => open(uri)),
  };
}

export const KEEL_TERMINAL_ENGINE = new InjectionToken<KeelTerminalLoader>('KEEL_TERMINAL_ENGINE', {
  providedIn: 'root',
  factory: () => loadTerminalEngine,
});
