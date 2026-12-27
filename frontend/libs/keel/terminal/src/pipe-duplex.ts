import { computed, signal, untracked, type Signal, type WritableSignal } from '@angular/core';
import type { KeelPipe } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { BehaviorSubject, fromEvent, map, switchMap, type Observable } from 'rxjs';
import type { KeelDuplex, KeelDuplexState } from './duplex';

const INPUT_FRAME = 0;
const SIZE_FRAME = 1;
const INPUT_HEADER = 3;
const SIZE_FRAME_LENGTH = 5;
const INPUT_CHUNK = 32 * 1024;
const SIZE_LIMIT = 500;
const FIRST_SIZE: KeelTerminalSize = { columns: 80, rows: 24 };

export interface KeelTerminalSize {
  columns: number;
  rows: number;
}

export type KeelPipeOpener = (size: KeelTerminalSize) => KeelPipe;

export type KeelTerminalEnding = 'draining' | 'expired' | 'limit' | 'lost';

const SAID_BY_SERVER = 'done';
const NAMED_ENDINGS: readonly KeelTerminalEnding[] = ['draining', 'expired', 'limit'];

function clamped(value: number): number {
  return Math.min(SIZE_LIMIT, Math.max(1, Math.trunc(value) || 1));
}

export class KeelPipeDuplex implements KeelDuplex {
  private readonly pipes: BehaviorSubject<KeelPipe>;
  private readonly current: WritableSignal<KeelPipe>;
  private socket: WebSocket | null = null;
  private size: KeelTerminalSize | null = null;
  private readonly hasOpened = signal(false);
  private readonly leftByCaller = signal(false);

  readonly state: Signal<KeelDuplexState>;
  readonly error: Signal<CallError | null>;
  readonly reason: Signal<string | null>;
  readonly opened = this.hasOpened.asReadonly();
  readonly ended: Signal<boolean>;
  readonly ending: Signal<KeelTerminalEnding | null>;
  readonly output: Observable<Uint8Array>;

  constructor(private readonly open: KeelPipeOpener) {
    const first = open(FIRST_SIZE);
    this.pipes = new BehaviorSubject(first);
    this.current = signal(first);
    this.state = computed(() => this.current().state().phase);
    this.error = computed(() => this.current().state().error);
    this.reason = computed(() => this.current().state().reason);
    this.ended = computed(
      () => this.state() === 'closed' && this.hasOpened() && !this.leftByCaller(),
    );
    this.ending = computed(() => {
      const reason = this.reason() ?? '';
      if (!this.ended() || reason === SAID_BY_SERVER) {
        return null;
      }
      return NAMED_ENDINGS.find((named) => named === reason) ?? 'lost';
    });
    const sockets = this.pipes.pipe(switchMap((pipe) => pipe.sockets));
    sockets.subscribe((socket) => {
      this.socket = socket;
      this.hasOpened.set(true);
      this.announce();
    });
    this.output = sockets.pipe(
      switchMap((socket) => fromEvent<MessageEvent<ArrayBuffer>>(socket, 'message')),
      map(({ data }) => new Uint8Array(data)),
    );
  }

  input(bytes: Uint8Array): void {
    for (let start = 0; start < bytes.length; start += INPUT_CHUNK) {
      const part = bytes.subarray(start, start + INPUT_CHUNK);
      const frame = new Uint8Array(INPUT_HEADER + part.length);
      frame[0] = INPUT_FRAME;
      new DataView(frame.buffer).setUint16(1, part.length);
      frame.set(part, INPUT_HEADER);
      this.send(frame);
    }
  }

  resize(cols: number, rows: number): void {
    this.size = { columns: clamped(cols), rows: clamped(rows) };
    this.announce();
  }

  close(): void {
    if (untracked(this.state) === 'closed') {
      return;
    }
    this.leftByCaller.set(true);
    untracked(this.current).close();
  }

  retry(): void {
    const phase = untracked(this.state);
    if (phase !== 'waiting' && phase !== 'closed') {
      return;
    }
    untracked(this.current).close();
    this.socket = null;
    this.hasOpened.set(false);
    this.leftByCaller.set(false);
    const pipe = this.open(this.size ?? FIRST_SIZE);
    this.current.set(pipe);
    this.pipes.next(pipe);
  }

  private announce(): void {
    if (this.size === null) {
      return;
    }
    const frame = new Uint8Array(SIZE_FRAME_LENGTH);
    const view = new DataView(frame.buffer);
    view.setUint8(0, SIZE_FRAME);
    view.setUint16(1, this.size.columns);
    view.setUint16(3, this.size.rows);
    this.send(frame);
  }

  private send(frame: Uint8Array): void {
    if (untracked(this.state) === 'open') {
      this.socket?.send(frame);
    }
  }
}
