import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  NgZone,
  afterNextRender,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxButtonComponent,
  PhxConfirmService,
  PhxIconButtonComponent,
  PhxSearchbarComponent,
} from '@globalart/phoenix-ui';
import type { FitAddon } from '@xterm/addon-fit';
import type { SearchAddon } from '@xterm/addon-search';
import type { Terminal } from '@xterm/xterm';
import type { Subscription } from 'rxjs';
import type { KeelDuplex, KeelDuplexState } from './duplex';
import { KEEL_TERMINAL_ENGINE } from './engine';
import {
  arrowSequence,
  cleanPaste,
  harden,
  openLink,
  pastedLines,
  runsAtOnce,
  withControl,
  type ArrowKey,
} from './guard';
import { KeelTerminalStylesComponent } from './styles.component';
import { readTheme } from './theme';

export const HELD_OUTPUT_LIMIT = 1024 * 1024;
export const PENDING_OUTPUT_LIMIT = 8 * 1024 * 1024;

type Problem = 'load' | 'lost' | 'paste' | 'copy';

const FONT_SIZE = 14;
const SCROLLBACK = 5000;
const PASTE_PREVIEW = 50;

@Component({
  selector: 'keel-terminal',
  imports: [
    KeelTerminalStylesComponent,
    PhxButtonComponent,
    PhxIconButtonComponent,
    PhxSearchbarComponent,
  ],
  templateUrl: './terminal.component.html',
  styleUrl: './terminal.component.css',
  host: {
    '[class.maximized]': 'maximized()',
    '[attr.data-state]': 'state()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelTerminalComponent {
  readonly duplex = input.required<KeelDuplex>();
  readonly label = input<string | null>(null);

  private readonly i18n = inject(KeelI18n);
  private readonly load = inject(KEEL_TERMINAL_ENGINE);
  private readonly confirm = inject(PhxConfirmService);
  private readonly zone = inject(NgZone);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  private readonly screen = viewChild.required<ElementRef<HTMLElement>>('screen');
  private readonly mount = viewChild.required<ElementRef<HTMLElement>>('mount');
  private readonly bar = viewChild.required<ElementRef<HTMLElement>>('bar');
  private readonly finder = viewChild(PhxSearchbarComponent);

  private terminal: Terminal | null = null;
  private fitter: FitAddon | null = null;
  private searcher: SearchAddon | null = null;
  private held: Uint8Array[] = [];
  private heldSize = 0;
  private pending = 0;
  private frame: number | null = null;
  private destroyed = false;
  private readonly releases: (() => void)[] = [];

  private readonly ready = signal(false);
  private readonly attempt = signal(0);
  private readonly broken = signal(false);
  protected readonly problem = signal<Problem | null>(null);
  protected readonly selected = signal(false);
  protected readonly control = signal(false);
  protected readonly searching = signal(false);
  protected readonly query = signal('');
  protected readonly missed = signal(false);
  protected readonly maximized = signal(false);

  protected readonly state = computed<KeelDuplexState>(() =>
    this.broken() ? 'closed' : this.duplex().state(),
  );
  protected readonly open = computed(() => this.state() === 'open');

  protected readonly text = computed(() => ({
    label: this.label() ?? this.i18n.t('keel.terminal.label'),
    input: this.i18n.t('keel.terminal.input'),
    close: this.i18n.t('keel.terminal.close'),
    closeShort: this.i18n.t('keel.terminal.closeShort'),
    paste: this.i18n.t('keel.terminal.paste'),
    copy: this.i18n.t('keel.terminal.copy'),
    search: this.i18n.t('keel.terminal.search'),
    previous: this.i18n.t('keel.terminal.previous'),
    next: this.i18n.t('keel.terminal.next'),
    searchClose: this.i18n.t('keel.terminal.searchClose'),
    notFound: this.i18n.t('keel.terminal.notFound'),
    maximize: this.i18n.t(this.maximized() ? 'keel.terminal.restore' : 'keel.terminal.maximize'),
    ended: this.i18n.t('keel.terminal.ended'),
    retry: this.i18n.t('keel.action.retry'),
    keys: this.i18n.t('keel.terminal.keys'),
    up: this.i18n.t('keel.terminal.up'),
    down: this.i18n.t('keel.terminal.down'),
    leave: this.i18n.t('keel.terminal.leave'),
  }));
  protected readonly stateText = computed(() => this.i18n.t(`keel.terminal.state.${this.state()}`));
  protected readonly problemText = computed(() => {
    const problem = this.problem();
    return problem === null ? '' : this.i18n.t(`keel.terminal.problem.${problem}`);
  });

  constructor() {
    let current: KeelDuplex | null = null;
    effect((onCleanup) => {
      const duplex = this.duplex();
      this.attempt();
      let subscription: Subscription | undefined;
      untracked(() => {
        if (current !== null && current !== duplex) {
          this.clear();
        }
        current = duplex;
        this.broken.set(false);
        this.zone.runOutsideAngular(() => {
          subscription = duplex.output.subscribe({
            next: (bytes) => this.receive(bytes),
            error: () => this.zone.run(() => this.broken.set(true)),
          });
        });
      });
      onCleanup(() => subscription?.unsubscribe());
    });

    effect(() => {
      const open = this.open();
      const duplex = this.duplex();
      if (open && this.ready()) {
        untracked(() => this.announceSize(duplex));
      }
    });

    afterNextRender(() => {
      this.guardInput();
      void this.start();
    });

    inject(DestroyRef).onDestroy(() => {
      this.destroyed = true;
      if (this.frame !== null) {
        cancelAnimationFrame(this.frame);
      }
      for (const release of this.releases) {
        release();
      }
      this.terminal?.dispose();
    });
  }

  protected async start(): Promise<void> {
    this.problem.set(null);
    try {
      const engine = await this.load();
      const view = this.document.defaultView;
      const family = view
        ?.getComputedStyle(this.host.nativeElement)
        .getPropertyValue('--phx-font-mono');
      const fontFamily = family?.trim() || 'monospace';
      await Promise.allSettled([this.document.fonts?.load(`${FONT_SIZE}px ${fontFamily}`)]);
      if (this.destroyed) {
        return;
      }
      this.zone.runOutsideAngular(() => {
        const terminal = engine.terminal({
          fontFamily,
          fontSize: FONT_SIZE,
          scrollback: SCROLLBACK,
          cursorBlink: true,
          minimumContrastRatio: 4.5,
          theme: readTheme(this.host.nativeElement),
        });
        this.terminal = terminal;
        harden(terminal);
        this.fitter = engine.fit();
        this.searcher = engine.search();
        terminal.loadAddon(this.fitter);
        terminal.loadAddon(this.searcher);
        terminal.loadAddon(engine.links((uri) => this.follow(uri)));
        terminal.open(this.mount().nativeElement);
        terminal.textarea?.setAttribute('aria-label', this.text().input);
        terminal.attachCustomKeyEventHandler((event) => this.onKey(event));
        terminal.onData((data) => this.typed(data));
        terminal.onBinary((data) => this.send(Uint8Array.from(data, (char) => char.charCodeAt(0))));
        terminal.onResize(({ cols, rows }) => {
          if (untracked(this.open)) {
            this.duplex().resize(cols, rows);
          }
        });
        terminal.onSelectionChange(() =>
          this.zone.run(() => this.selected.set(terminal.hasSelection())),
        );
        this.watch();
        this.fit();
        for (const bytes of this.held) {
          this.write(bytes);
        }
        this.held = [];
        this.heldSize = 0;
      });
      this.ready.set(true);
    } catch (error) {
      console.error(error);
      this.terminal?.dispose();
      this.terminal = null;
      this.problem.set('load');
    }
  }

  protected close(): void {
    this.duplex().close();
  }

  protected retry(): void {
    const failed = this.broken();
    this.problem.set(null);
    this.duplex().retry();
    if (failed) {
      this.attempt.update((count) => count + 1);
    }
    this.terminal?.focus();
  }

  protected async pasteClipboard(): Promise<void> {
    let text: string;
    try {
      text = await navigator.clipboard.readText();
    } catch {
      this.problem.set('paste');
      return;
    }
    await this.paste(text);
  }

  async paste(text: string): Promise<void> {
    const terminal = this.terminal;
    const clean = cleanPaste(text);
    if (terminal === null || clean === '' || !this.open()) {
      return;
    }
    if (runsAtOnce(clean)) {
      const lines = pastedLines(clean);
      const confirmed = await this.confirm.confirm({
        title: this.i18n.t('keel.terminal.confirm.title'),
        text: this.i18n.t('keel.terminal.confirm.text', { count: lines.length }),
        items: lines.slice(0, PASTE_PREVIEW),
        confirmLabel: this.i18n.t('keel.terminal.paste'),
      });
      if (!confirmed || this.destroyed || !this.open()) {
        return;
      }
    }
    terminal.paste(clean);
    terminal.focus();
  }

  protected async copy(): Promise<void> {
    const selection = this.terminal?.getSelection() ?? '';
    if (selection === '') {
      return;
    }
    try {
      await navigator.clipboard.writeText(selection);
      this.problem.set(null);
    } catch {
      this.problem.set('copy');
    }
  }

  protected toggleSearch(): void {
    if (this.searching()) {
      this.closeSearch();
      return;
    }
    this.searching.set(true);
    afterNextRender(() => this.finder()?.focus(), { injector: this.injector });
  }

  protected closeSearch(): void {
    this.searching.set(false);
    this.query.set('');
    this.missed.set(false);
    this.searcher?.clearDecorations();
    this.terminal?.clearSelection();
    this.terminal?.focus();
  }

  protected search(query: string): void {
    this.query.set(query);
    this.find(1);
  }

  protected find(direction: 1 | -1): void {
    const query = this.query();
    const searcher = this.searcher;
    if (searcher === null || query === '') {
      this.missed.set(false);
      return;
    }
    const found = direction === 1 ? searcher.findNext(query) : searcher.findPrevious(query);
    this.missed.set(!found);
  }

  protected toggleMaximized(): void {
    this.maximized.update((maximized) => !maximized);
  }

  protected press(key: 'escape' | 'tab' | ArrowKey): void {
    const terminal = this.terminal;
    if (terminal === null) {
      return;
    }
    let data = String.fromCharCode(key === 'tab' ? 9 : 27);
    if (key === 'up' || key === 'down') {
      data = arrowSequence(key, terminal.modes.applicationCursorKeysMode, this.control());
    }
    this.control.set(false);
    this.send(new TextEncoder().encode(data));
    terminal.focus();
  }

  protected toggleControl(): void {
    this.control.update((control) => !control);
    this.terminal?.focus();
  }

  protected holdFocus(event: Event): void {
    event.preventDefault();
  }

  private typed(data: string): void {
    let sent = data;
    if (untracked(this.control) && data.length === 1) {
      sent = withControl(data);
      this.zone.run(() => this.control.set(false));
    }
    this.send(new TextEncoder().encode(sent));
  }

  private send(bytes: Uint8Array): void {
    if (untracked(this.open)) {
      this.duplex().input(bytes);
    }
  }

  private follow(uri: string): void {
    const view = this.document.defaultView;
    if (view !== null) {
      openLink(uri, view);
    }
  }

  private onKey(event: KeyboardEvent): boolean {
    if (!event.ctrlKey || !event.shiftKey) {
      return true;
    }
    const actions: Partial<Record<string, () => void>> = {
      Enter: () =>
        this.bar().nativeElement.querySelector<HTMLElement>('button:not([disabled])')?.focus(),
      KeyF: () => this.toggleSearch(),
      KeyC: () => void this.copy(),
    };
    const action = actions[event.code === 'NumpadEnter' ? 'Enter' : event.code];
    if (action === undefined) {
      return event.code !== 'KeyV';
    }
    if (event.type === 'keydown') {
      event.preventDefault();
      this.zone.run(action);
    }
    return false;
  }

  private receive(bytes: Uint8Array): void {
    if (this.terminal !== null) {
      this.write(bytes);
      return;
    }
    if (this.heldSize + bytes.length > HELD_OUTPUT_LIMIT) {
      this.lose();
      return;
    }
    this.held.push(bytes);
    this.heldSize += bytes.length;
  }

  private write(bytes: Uint8Array): void {
    if (this.pending + bytes.length > PENDING_OUTPUT_LIMIT) {
      this.lose();
      return;
    }
    this.pending += bytes.length;
    this.terminal?.write(bytes, () => {
      this.pending -= bytes.length;
    });
  }

  private lose(): void {
    if (untracked(this.problem) !== 'lost') {
      this.zone.run(() => this.problem.set('lost'));
    }
  }

  private clear(): void {
    this.held = [];
    this.heldSize = 0;
    this.problem.set(null);
    this.control.set(false);
    this.terminal?.reset();
  }

  private announceSize(duplex: KeelDuplex): void {
    const terminal = this.terminal;
    if (terminal !== null) {
      duplex.resize(terminal.cols, terminal.rows);
    }
  }

  private fit(): void {
    this.fitter?.fit();
  }

  private watch(): void {
    const view = this.document.defaultView;
    const resize = new ResizeObserver(() => {
      if (this.frame !== null) {
        cancelAnimationFrame(this.frame);
      }
      this.frame = requestAnimationFrame(() => {
        this.frame = null;
        this.fit();
      });
    });
    resize.observe(this.mount().nativeElement);
    const repaint = (): void => {
      if (this.terminal !== null) {
        this.terminal.options.theme = readTheme(this.host.nativeElement);
      }
    };
    const theme = new MutationObserver(repaint);
    theme.observe(this.document.documentElement, {
      attributes: true,
      attributeFilter: ['data-theme', 'class', 'style'],
    });
    const scheme = view?.matchMedia?.('(prefers-color-scheme: dark)');
    scheme?.addEventListener('change', repaint);
    this.releases.push(
      () => resize.disconnect(),
      () => theme.disconnect(),
      () => scheme?.removeEventListener('change', repaint),
    );
  }

  private guardInput(): void {
    const screen = this.screen().nativeElement;
    const take = (data: DataTransfer | null): void => {
      const text = data?.getData('text/plain') ?? '';
      void this.zone.run(() => this.paste(text));
    };
    const onPaste = (event: ClipboardEvent): void => {
      event.preventDefault();
      event.stopPropagation();
      take(event.clipboardData);
    };
    const onDrop = (event: DragEvent): void => {
      event.preventDefault();
      event.stopPropagation();
      take(event.dataTransfer);
    };
    const onDrag = (event: DragEvent): void => event.preventDefault();
    screen.addEventListener('paste', onPaste, true);
    screen.addEventListener('drop', onDrop, true);
    screen.addEventListener('dragover', onDrag, true);
    this.releases.push(
      () => screen.removeEventListener('paste', onPaste, true),
      () => screen.removeEventListener('drop', onDrop, true),
      () => screen.removeEventListener('dragover', onDrag, true),
    );
  }
}
