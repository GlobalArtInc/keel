import { computed, signal, untracked } from '@angular/core';
import type { FitAddon } from '@xterm/addon-fit';
import type { SearchAddon } from '@xterm/addon-search';
import type { Terminal } from '@xterm/xterm';
import type { KeelDuplex, KeelDuplexState } from './duplex';
import { harden, isReport, needsReview, runsAtOnce } from './guard';

export const HELD_OUTPUT_LIMIT = 1024 * 1024;
export const PENDING_OUTPUT_LIMIT = 8 * 1024 * 1024;

export interface TerminalParts {
  readonly terminal: Terminal;
  readonly fitter: FitAddon;
  readonly searcher: SearchAddon;
}

export interface TerminalSessionHost {
  typed(data: string): string;
  review(text: string): void;
  lost(): void;
}

export class TerminalSession {
  private readonly failed = signal(false);
  private readonly shown = signal(false);
  private readonly encoder = new TextEncoder();
  private current: TerminalParts | null = null;
  private held: Uint8Array[] = [];
  private heldSize = 0;
  private pending = 0;
  private pressed: string | null = null;
  private inserting = false;
  private ended = false;

  readonly state = computed<KeelDuplexState>(() =>
    this.failed() ? 'closed' : this.duplex.state(),
  );
  readonly open = computed(() => this.state() === 'open');
  readonly mounted = this.shown.asReadonly();

  constructor(
    readonly duplex: KeelDuplex,
    private readonly host: TerminalSessionHost,
  ) {}

  get parts(): TerminalParts | null {
    return this.current;
  }

  attach(parts: TerminalParts): void {
    const { terminal } = parts;
    harden(terminal);
    terminal.onKey(({ key }) => {
      this.pressed = key;
    });
    terminal.onData((data) => this.take(data));
    terminal.onBinary((data) => this.takeBinary(data));
    terminal.onResize(() => {
      if (untracked(this.open)) {
        this.announce();
      }
    });
    this.current = parts;
    for (const bytes of this.held) {
      this.write(bytes);
    }
    this.held = [];
    this.heldSize = 0;
    this.shown.set(true);
  }

  receive(bytes: Uint8Array): void {
    if (this.ended) {
      return;
    }
    if (this.current !== null) {
      this.write(bytes);
      return;
    }
    if (this.heldSize + bytes.length > HELD_OUTPUT_LIMIT) {
      this.host.lost();
      return;
    }
    this.held.push(bytes);
    this.heldSize += bytes.length;
  }

  fail(): void {
    this.failed.set(true);
  }

  send(data: string): void {
    this.sendBytes(this.encoder.encode(data));
  }

  insert(text: string): void {
    this.inserting = true;
    try {
      this.current?.terminal.paste(text);
    } finally {
      this.inserting = false;
    }
  }

  announce(): void {
    if (this.current !== null) {
      this.duplex.resize(this.current.terminal.cols, this.current.terminal.rows);
    }
  }

  focus(): void {
    this.current?.terminal.focus();
  }

  end(): void {
    this.ended = true;
    this.held = [];
    this.heldSize = 0;
    const terminal = this.current?.terminal;
    this.current = null;
    terminal?.dispose();
  }

  private take(data: string): void {
    const pressed = this.pressed === data;
    this.pressed = null;
    if (this.inserting || (!pressed && isReport(data))) {
      this.send(data);
      return;
    }
    if (!pressed && needsReview(data)) {
      this.review(data);
      return;
    }
    this.send(this.host.typed(data));
  }

  private takeBinary(data: string): void {
    if (runsAtOnce(data)) {
      this.review(data);
      return;
    }
    this.sendBytes(Uint8Array.from(data, (char) => char.charCodeAt(0)));
  }

  private review(text: string): void {
    if (!this.ended && untracked(this.open)) {
      this.host.review(text);
    }
  }

  private sendBytes(bytes: Uint8Array): void {
    if (!this.ended && untracked(this.open)) {
      this.duplex.input(bytes);
    }
  }

  private write(bytes: Uint8Array): void {
    if (this.pending + bytes.length > PENDING_OUTPUT_LIMIT) {
      this.host.lost();
      return;
    }
    this.pending += bytes.length;
    this.current?.terminal.write(bytes, () => {
      this.pending -= bytes.length;
    });
  }
}
