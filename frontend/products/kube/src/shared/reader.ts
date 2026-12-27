import { signal } from '@angular/core';
import type { CallError, Envelope } from '@globalart/keel/meta';
import type { Observable } from 'rxjs';
import { callErrorOf } from './call';

export class Reader<T> {
  readonly data = signal<T | null>(null);
  readonly failure = signal<CallError | null>(null);

  private turn = 0;
  private reading = false;
  private outdated = false;
  private closed = false;

  constructor(private readonly call: () => Observable<Envelope<T>>) {}

  load(): void {
    if (this.closed) {
      return;
    }
    const turn = ++this.turn;
    this.reading = true;
    this.outdated = false;
    this.call().subscribe({
      next: (envelope) => this.settle(turn, envelope),
      error: (error: unknown) => this.settle(turn, { ok: false, error: callErrorOf(error) }),
    });
  }

  refresh(): void {
    if (this.reading) {
      this.outdated = true;
    } else {
      this.load();
    }
  }

  restart(): void {
    this.data.set(null);
    this.failure.set(null);
    this.load();
  }

  close(): void {
    this.closed = true;
  }

  private settle(turn: number, envelope: Envelope<T>): void {
    if (turn !== this.turn || this.closed) {
      return;
    }
    this.reading = false;
    if (envelope.ok) {
      this.data.set(envelope.data);
      this.failure.set(null);
    } else {
      this.failure.set(envelope.error);
      if (envelope.error.code === 'not_found') {
        this.data.set(null);
      }
    }
    if (this.outdated) {
      this.load();
    }
  }
}
