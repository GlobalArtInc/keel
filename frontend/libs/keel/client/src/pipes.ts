import { DOCUMENT } from '@angular/common';
import { Injectable, inject, signal, type Signal } from '@angular/core';
import type { CallError, Envelope, PipeTicket } from '@globalart/keel/meta';
import { BehaviorSubject, defer, filter, type Observable, type Subscription } from 'rxjs';
import { KeelClient } from './client';
import { MAX_BACKOFF_MS, MIN_BACKOFF_MS } from './events';
import { KEEL_READY_PROBE, type ReadyProbe } from './restart';
import { KEEL_WEB_SOCKET, type WebSocketFactory } from './socket';

export const PIPE_PROTOCOL = 'keel.pipe.1';

export type PipePhase = 'connecting' | 'open' | 'waiting' | 'closed';

export interface PipeOptions {
  once?: boolean;
}

export interface PipeState {
  phase: PipePhase;
  reason: string | null;
  error: CallError | null;
}

interface PipeContext {
  client: KeelClient;
  probe: ReadyProbe;
  connect: WebSocketFactory;
  document: Document;
}

const STABLE_MS = 10000;
const MAX_UNOPENED = 3;
const NORMAL_CLOSURE = 1000;
const RECONNECT_CODES: ReadonlySet<number> = new Set([1006, 1011, 1012]);
const CONNECTING: PipeState = { phase: 'connecting', reason: null, error: null };
const UNREACHABLE: CallError = { code: 'unavailable', key: 'keel.error.pipe_unreachable' };
const UNAVAILABLE: CallError = { code: 'unavailable', key: 'keel.error.unavailable' };

export class KeelPipe {
  private readonly current = signal<PipeState>(CONNECTING);
  private readonly live = new BehaviorSubject<WebSocket | null>(null);
  private socket: WebSocket | null = null;
  private pending: Subscription | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private backoff = MIN_BACKOFF_MS;
  private round = 0;
  private unopened = 0;
  private disposed = false;
  private readonly once: boolean;

  readonly state: Signal<PipeState> = this.current.asReadonly();
  readonly sockets: Observable<WebSocket> = this.live.pipe(
    filter((socket): socket is WebSocket => socket !== null),
  );

  constructor(
    private readonly context: PipeContext,
    private readonly func: string,
    private readonly params: unknown,
    options: PipeOptions = {},
  ) {
    this.once = options.once ?? false;
    this.connect();
  }

  retry(): void {
    const { phase } = this.current();
    if (this.disposed || (phase !== 'waiting' && phase !== 'closed')) {
      return;
    }
    this.cancel();
    this.unopened = 0;
    this.connect();
  }

  close(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.cancel();
    this.pending?.unsubscribe();
    const socket = this.socket;
    this.socket = null;
    this.current.set({ phase: 'closed', reason: null, error: null });
    this.live.complete();
    socket?.close(NORMAL_CLOSURE);
  }

  private connect(): void {
    this.current.set(CONNECTING);
    this.pending = defer(() =>
      this.context.client.call<PipeTicket>(this.func, this.params),
    ).subscribe({
      next: (envelope) => this.answered(envelope),
      error: () => this.threw(),
    });
  }

  private threw(): void {
    if (this.once) {
      this.current.set({ phase: 'closed', reason: null, error: UNAVAILABLE });
    } else {
      this.wait(null);
    }
  }

  private answered(envelope: Envelope<PipeTicket>): void {
    if (envelope.ok) {
      this.dial(envelope.data);
    } else if (envelope.error.code === 'unavailable' && !this.once) {
      this.wait(null);
    } else {
      this.current.set({ phase: 'closed', reason: null, error: envelope.error });
    }
  }

  private dial(ticket: PipeTicket): void {
    let socket: WebSocket;
    try {
      const url = new URL(ticket.path, this.context.document.baseURI);
      url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
      socket = this.context.connect(url.href, [PIPE_PROTOCOL, ticket.ticket]);
    } catch {
      this.missed(null);
      return;
    }
    this.follow(socket);
  }

  private follow(socket: WebSocket): void {
    let openedAt: number | null = null;
    this.socket = socket;
    socket.binaryType = 'arraybuffer';
    socket.addEventListener('open', () => {
      if (this.socket !== socket) {
        return;
      }
      openedAt = Date.now();
      this.unopened = 0;
      this.current.set({ phase: 'open', reason: null, error: null });
      this.live.next(socket);
    });
    socket.addEventListener('close', (event) => {
      if (this.socket !== socket) {
        return;
      }
      this.socket = null;
      this.live.next(null);
      if (openedAt !== null && Date.now() - openedAt >= STABLE_MS) {
        this.backoff = MIN_BACKOFF_MS;
      }
      const reason = event.reason || null;
      const reconnects = !this.once && RECONNECT_CODES.has(event.code);
      if (openedAt === null && (this.once || reconnects)) {
        this.missed(reason);
      } else if (reconnects) {
        this.wait(reason);
      } else {
        this.current.set({ phase: 'closed', reason, error: null });
      }
    });
  }

  private missed(reason: string | null): void {
    this.unopened += 1;
    if (!this.once && this.unopened < MAX_UNOPENED) {
      this.wait(reason);
    } else {
      this.current.set({ phase: 'closed', reason, error: UNREACHABLE });
    }
  }

  private wait(reason: string | null): void {
    this.current.set({ phase: 'waiting', reason, error: null });
    this.schedule();
  }

  private schedule(): void {
    const delay = this.backoff;
    const round = this.round;
    this.backoff = Math.min(delay * 2, MAX_BACKOFF_MS);
    this.timer = setTimeout(() => void this.resume(round), delay);
  }

  private async resume(round: number): Promise<void> {
    const ready = await this.context.probe().catch(() => false);
    if (round !== this.round) {
      return;
    }
    if (ready) {
      this.connect();
    } else {
      this.schedule();
    }
  }

  private cancel(): void {
    this.round += 1;
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }
}

@Injectable({ providedIn: 'root' })
export class KeelPipes {
  private readonly context: PipeContext = {
    client: inject(KeelClient),
    probe: inject(KEEL_READY_PROBE),
    connect: inject(KEEL_WEB_SOCKET),
    document: inject(DOCUMENT),
  };

  open(func: string, params: unknown = {}, options: PipeOptions = {}): KeelPipe {
    return new KeelPipe(this.context, func, params, options);
  }
}
