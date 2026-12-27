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
  PhxIconButtonComponent,
  PhxModalService,
  PhxSearchbarComponent,
  type PhxModalRef,
} from '@globalart/phoenix-ui';
import { firstValueFrom, type Subscription } from 'rxjs';
import type { KeelDuplex, KeelDuplexState } from './duplex';
import { KEEL_TERMINAL_ENGINE, type KeelTerminalEngine } from './engine';
import {
  PASTE_BYTES,
  PASTE_LINES,
  arrowSequence,
  cleanPaste,
  endsLine,
  openLink,
  pasteSize,
  runsAtOnce,
  withControl,
  type ArrowKey,
  type PasteSize,
} from './guard';
import { KeelTerminalPasteComponent } from './paste.component';
import { TerminalSession } from './session';
import { KeelTerminalStylesComponent } from './styles.component';
import { readTheme } from './theme';

type ProblemKind = 'load' | 'lost' | 'paste' | 'large' | 'copy';

interface Problem {
  readonly kind: ProblemKind;
  readonly params?: Record<string, number>;
}

const FONT_SIZE = 14;
const SCROLLBACK = 5000;
const PASTE_WIDTH = 720;

let questions = 0;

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
  readonly retryText = input<string | null>(null);

  private readonly i18n = inject(KeelI18n);
  private readonly load = inject(KEEL_TERMINAL_ENGINE);
  private readonly modals = inject(PhxModalService);
  private readonly zone = inject(NgZone);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  private readonly screen = viewChild.required<ElementRef<HTMLElement>>('screen');
  private readonly mount = viewChild.required<ElementRef<HTMLElement>>('mount');
  private readonly foot = viewChild.required<ElementRef<HTMLElement>>('foot');
  private readonly closer = viewChild.required<string, ElementRef<HTMLElement>>('closer', {
    read: ElementRef,
  });
  private readonly again = viewChild<string, ElementRef<HTMLElement>>('again', {
    read: ElementRef,
  });
  private readonly finder = viewChild(PhxSearchbarComponent);

  private engine: KeelTerminalEngine | null = null;
  private subscription: Subscription | null = null;
  private question: PhxModalRef<boolean, string> | null = null;
  private unfinished = false;
  private frame: number | null = null;
  private destroyed = false;
  private readonly releases: (() => void)[] = [];

  private readonly session = signal<TerminalSession | null>(null);
  protected readonly problem = signal<Problem | null>(null);
  protected readonly selected = signal(false);
  protected readonly control = signal(false);
  protected readonly searching = signal(false);
  protected readonly query = signal('');
  protected readonly missed = signal(false);
  protected readonly maximized = signal(false);

  protected readonly state = computed<KeelDuplexState>(
    () => this.session()?.state() ?? this.duplex().state(),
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
    status: this.i18n.t('keel.terminal.status'),
    leave: this.i18n.t('keel.terminal.leave'),
  }));
  protected readonly stateText = computed(() => this.i18n.t(`keel.terminal.state.${this.state()}`));
  protected readonly problemText = computed(() => {
    const problem = this.problem();
    return problem === null
      ? ''
      : this.i18n.t(`keel.terminal.problem.${problem.kind}`, problem.params);
  });

  constructor() {
    effect(() => {
      const duplex = this.duplex();
      untracked(() => this.connect(duplex));
    });

    effect(() => {
      const session = this.session();
      if (session !== null && session.mounted() && session.open()) {
        untracked(() => session.announce());
      }
    });

    effect(() => {
      if (!this.open()) {
        untracked(() => this.question?.close(false));
      }
    });

    effect(() => {
      if (this.state() === 'closed') {
        afterNextRender(() => this.offerRetry(), { injector: this.injector });
      }
    });

    afterNextRender(() => {
      this.guardInput();
      this.watch();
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
      this.subscription?.unsubscribe();
      this.question?.close(false);
      this.session()?.end();
      this.session.set(null);
    });
  }

  protected async start(): Promise<void> {
    this.problem.set(null);
    try {
      const engine = await this.load();
      await Promise.allSettled([this.document.fonts?.load(`${FONT_SIZE}px ${this.fontFamily()}`)]);
      if (this.destroyed || this.engine !== null) {
        return;
      }
      this.engine = engine;
      const session = this.session();
      if (session !== null) {
        this.show(session);
      }
    } catch (error) {
      this.unloaded(error);
    }
  }

  protected close(): void {
    this.session()?.duplex.close();
  }

  protected retry(): void {
    const duplex = this.session()?.duplex;
    if (duplex === undefined) {
      return;
    }
    const session = this.renew(duplex);
    duplex.retry();
    if (this.subscription === null || this.subscription.closed) {
      this.listen(duplex);
    }
    session.focus();
  }

  protected async pasteClipboard(): Promise<void> {
    const session = this.session();
    let text: string;
    try {
      text = await navigator.clipboard.readText();
    } catch {
      if (this.session() === session) {
        this.problem.set({ kind: 'paste' });
      }
      return;
    }
    if (this.session() === session) {
      await this.paste(text);
    }
  }

  async paste(text: string): Promise<void> {
    const session = this.session();
    if (session === null || !session.mounted() || !session.open()) {
      return;
    }
    this.settle();
    const clean = cleanPaste(text);
    if (clean === '') {
      return;
    }
    const size = pasteSize(clean);
    if (size.lines > PASTE_LINES || size.bytes > PASTE_BYTES) {
      this.refuse(size);
      return;
    }
    if (runsAtOnce(clean) && !(await this.ask(clean))) {
      return;
    }
    if (this.session() !== session || !session.open()) {
      return;
    }
    session.insert(clean);
    session.focus();
  }

  protected async copy(): Promise<void> {
    const session = this.session();
    const selection = session?.parts?.terminal.getSelection() ?? '';
    if (selection === '') {
      return;
    }
    let copied = true;
    try {
      await navigator.clipboard.writeText(selection);
    } catch {
      copied = false;
    }
    if (this.session() !== session) {
      return;
    }
    if (copied) {
      this.settle();
    } else {
      this.problem.set({ kind: 'copy' });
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
    const session = this.session();
    session?.parts?.searcher.clearDecorations();
    session?.parts?.terminal.clearSelection();
    session?.focus();
  }

  protected search(query: string): void {
    this.query.set(query);
    this.find(1);
  }

  protected find(direction: 1 | -1): void {
    const query = this.query();
    const searcher = this.session()?.parts?.searcher;
    if (searcher === undefined || query === '') {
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
    const session = this.session();
    const terminal = session?.parts?.terminal;
    if (session === null || terminal === undefined) {
      return;
    }
    let data = String.fromCharCode(key === 'tab' ? 9 : 27);
    if (key === 'up' || key === 'down') {
      data = arrowSequence(key, terminal.modes.applicationCursorKeysMode, this.control());
    }
    this.control.set(false);
    session.send(data);
    session.focus();
  }

  protected toggleControl(): void {
    this.control.update((control) => !control);
    this.session()?.focus();
  }

  protected absorb(event: KeyboardEvent): void {
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    const printable = event.key.length === 1;
    if (printable && event.key !== ' ') {
      this.unfinished = true;
    }
    if ((printable || event.key === 'Enter') && (this.unfinished || event.repeat)) {
      event.preventDefault();
    }
    if (event.type === 'keydown' && (event.key === 'Enter' || event.key === 'Tab')) {
      this.unfinished = false;
    }
  }

  protected holdFocus(event: Event): void {
    event.preventDefault();
  }

  private connect(duplex: KeelDuplex): void {
    this.question?.close(false);
    const typing = this.session()?.parts?.terminal.element?.contains(this.document.activeElement);
    this.subscription?.unsubscribe();
    this.renew(duplex);
    this.listen(duplex);
    if (typing === true) {
      this.leave();
    }
  }

  private listen(duplex: KeelDuplex): void {
    this.zone.runOutsideAngular(() => {
      this.subscription = duplex.output.subscribe({
        next: (bytes) => untracked(this.session)?.receive(bytes),
        error: () => this.zone.run(() => untracked(this.session)?.fail()),
      });
    });
  }

  private renew(duplex: KeelDuplex): TerminalSession {
    this.question?.close(false);
    this.session()?.end();
    this.unfinished = false;
    this.selected.set(false);
    this.control.set(false);
    this.missed.set(false);
    this.settle();
    const session = new TerminalSession(duplex, {
      typed: (data) => this.typed(data),
      review: (text) => this.zone.run(() => void this.paste(text)),
      lost: () => this.lose(),
    });
    this.session.set(session);
    try {
      this.show(session);
    } catch (error) {
      this.unloaded(error);
    }
    return session;
  }

  private show(session: TerminalSession): void {
    const engine = this.engine;
    if (engine === null) {
      return;
    }
    this.zone.runOutsideAngular(() => {
      const terminal = engine.terminal({
        fontFamily: this.fontFamily(),
        fontSize: FONT_SIZE,
        lineHeight: 1.12,
        scrollback: SCROLLBACK,
        cursorBlink: true,
        minimumContrastRatio: 4.5,
        theme: readTheme(this.host.nativeElement),
      });
      try {
        const fitter = engine.fit();
        const searcher = engine.search();
        terminal.loadAddon(fitter);
        terminal.loadAddon(searcher);
        terminal.loadAddon(engine.links((uri) => this.follow(uri)));
        terminal.open(this.mount().nativeElement);
        terminal.textarea?.setAttribute('aria-label', this.text().input);
        terminal.attachCustomKeyEventHandler((event) => this.onKey(event));
        terminal.onSelectionChange(() =>
          this.zone.run(() => this.selected.set(terminal.hasSelection())),
        );
        fitter.fit();
        session.attach({ terminal, fitter, searcher });
      } catch (error) {
        terminal.dispose();
        throw error;
      }
    });
  }

  private unloaded(error: unknown): void {
    console.error(error);
    this.engine = null;
    this.problem.set({ kind: 'load' });
  }

  private fontFamily(): string {
    const family = this.document.defaultView
      ?.getComputedStyle(this.host.nativeElement)
      .getPropertyValue('--phx-font-mono');
    return family?.trim() || 'monospace';
  }

  private async ask(text: string): Promise<boolean> {
    this.question?.close(false);
    questions += 1;
    const question = this.modals.open<KeelTerminalPasteComponent, string, boolean>(
      KeelTerminalPasteComponent,
      {
        title: this.i18n.t('keel.terminal.confirm.title'),
        width: PASTE_WIDTH,
        data: text,
        key: `keel-terminal-paste-${questions}`,
      },
    );
    this.question = question;
    const confirmed = await firstValueFrom(question.afterClosed);
    if (this.question === question) {
      this.question = null;
    }
    return confirmed === true;
  }

  private refuse(size: PasteSize): void {
    this.problem.set({
      kind: 'large',
      params: {
        lines: size.lines,
        size: Math.ceil(size.bytes / 1024),
        maxLines: PASTE_LINES,
        maxSize: PASTE_BYTES / 1024,
      },
    });
  }

  private settle(): void {
    if (this.problem()?.kind !== 'load') {
      this.problem.set(null);
    }
  }

  private typed(data: string): string {
    let sent = data;
    if (untracked(this.control) && data.length === 1) {
      sent = withControl(data);
      this.zone.run(() => this.control.set(false));
    }
    this.unfinished = !endsLine(sent);
    return sent;
  }

  private offerRetry(): void {
    const active = this.document.activeElement;
    if (
      this.state() === 'closed' &&
      (this.screen().nativeElement.contains(active) || this.closer().nativeElement === active)
    ) {
      this.again()?.nativeElement.focus();
    }
  }

  private leave(): void {
    this.foot().nativeElement.focus();
  }

  private follow(uri: string): void {
    const view = this.document.defaultView;
    if (view !== null) {
      openLink(uri, view);
    }
  }

  private onKey(event: KeyboardEvent): boolean {
    if (event.key === 'Tab' && untracked(this.state) === 'closed') {
      return false;
    }
    if (!event.ctrlKey || !event.shiftKey) {
      return true;
    }
    const actions: Partial<Record<string, () => void>> = {
      Enter: () => this.leave(),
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

  private lose(): void {
    if (untracked(this.problem)?.kind !== 'lost') {
      this.zone.run(() => this.problem.set({ kind: 'lost' }));
    }
  }

  private watch(): void {
    const view = this.document.defaultView;
    const resize = new ResizeObserver(() => {
      if (this.frame !== null) {
        cancelAnimationFrame(this.frame);
      }
      this.frame = requestAnimationFrame(() => {
        this.frame = null;
        this.session()?.parts?.fitter.fit();
      });
    });
    resize.observe(this.mount().nativeElement);
    const repaint = (): void => {
      const terminal = this.session()?.parts?.terminal;
      if (terminal !== undefined) {
        terminal.options.theme = readTheme(this.host.nativeElement);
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
