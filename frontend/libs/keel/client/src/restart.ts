import {
  DestroyRef,
  Injectable,
  InjectionToken,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { Subject, type Observable } from 'rxjs';
import { KeelBoot } from './boot';
import { KeelCallError, KeelClient } from './client';
import { KeelEvents, type EventsPhase } from './events';

export const READY_PATH = '/readyz';
export const PROBE_INTERVAL_MS = 1000;
export const PROBE_TIMEOUT_MS = 3000;
export const LOSS_DELAY_MS = 2000;
export const EXPECT_WINDOW_MS = 60000;
export const STALL_MS = 60000;

const READY_STATUS = 200;

type Reach = 'ok' | 'answered' | 'silent';

type Timer = ReturnType<typeof setTimeout> | ReturnType<typeof setInterval>;

export function announcesRestart(data: unknown): boolean {
  return typeof data === 'object' && data !== null && Reflect.get(data, 'restart') === true;
}

export type ReadyProbe = () => Promise<boolean>;

export const KEEL_READY_PROBE = new InjectionToken<ReadyProbe>('KEEL_READY_PROBE', {
  providedIn: 'root',
  factory: () => async () => {
    try {
      const response = await fetch(READY_PATH, {
        cache: 'no-store',
        credentials: 'omit',
        signal: AbortSignal.timeout(PROBE_TIMEOUT_MS),
      });
      return response.status === READY_STATUS;
    } catch {
      return false;
    }
  },
});

@Injectable({ providedIn: 'root' })
export class KeelRestart {
  private readonly events = inject(KeelEvents);
  private readonly boot = inject(KeelBoot);
  private readonly probe = inject(KEEL_READY_PROBE);
  private readonly shown = signal(false);
  private readonly holds = signal(0);
  private readonly planned = signal(false);
  private readonly silent = signal(false);
  private readonly returned = new Subject<void>();
  private watching = false;
  private failed = false;
  private dropped = false;
  private asking = false;
  private refetching = false;
  private session = 0;
  private phase: EventsPhase = 'idle';
  private who: string | null | undefined = undefined;
  private ticker: Timer | null = null;
  private lossTimer: ReturnType<typeof setTimeout> | null = null;
  private windowTimer: ReturnType<typeof setTimeout> | null = null;
  private stallTimer: ReturnType<typeof setTimeout> | null = null;

  readonly visible = computed(() => this.shown() && this.holds() === 0);
  readonly expected = this.planned.asReadonly();
  readonly stalled = this.silent.asReadonly();
  readonly recovered$: Observable<void> = this.returned.asObservable();

  constructor() {
    inject(DestroyRef).onDestroy(() => this.end());
    inject(KeelClient)
      .unauthenticated.pipe(takeUntilDestroyed())
      .subscribe(() => this.end());
    effect(() => {
      const phase = this.events.state().phase;
      untracked(() => this.streamAt(phase));
    });
    effect(() => {
      const id = this.boot.principal()?.id ?? null;
      untracked(() => this.principalAt(id));
    });
  }

  expect(): void {
    this.begin();
    this.planned.set(true);
    this.shown.set(true);
    if (!this.dropped && this.windowTimer === null) {
      this.windowTimer = setTimeout(() => this.end(), EXPECT_WINDOW_MS);
    }
  }

  hold(): () => void {
    let isHeld = true;
    this.holds.update((holds) => holds + 1);
    return () => {
      if (isHeld) {
        isHeld = false;
        this.holds.update((holds) => holds - 1);
      }
    };
  }

  retry(): void {
    void this.ask(true);
  }

  private get down(): boolean {
    return this.failed || this.dropped;
  }

  private principalAt(id: string | null): void {
    const before = this.who;
    this.who = id;
    if (before !== undefined && before !== id && this.watching) {
      this.end();
    }
  }

  private streamAt(phase: EventsPhase): void {
    const before = this.phase;
    this.phase = phase;
    if (phase === 'open') {
      if (this.watching && this.dropped) {
        void this.settle();
      }
      return;
    }
    if (before === 'open' && (phase === 'connecting' || phase === 'closed')) {
      this.lost();
    }
  }

  private lost(): void {
    const fresh = !this.watching;
    this.begin();
    this.markDropped();
    if (fresh) {
      this.lossTimer = setTimeout(() => {
        this.lossTimer = null;
        if (this.watching) {
          this.shown.set(true);
        }
      }, LOSS_DELAY_MS);
    }
  }

  private begin(): void {
    if (this.watching) {
      return;
    }
    this.watching = true;
    this.failed = false;
    this.dropped = false;
    this.session += 1;
    this.ticker = setInterval(() => void this.ask(), PROBE_INTERVAL_MS);
    void this.ask();
  }

  private markFailed(): void {
    this.failed = true;
    this.armStall();
  }

  private markDropped(): void {
    this.dropped = true;
    this.stop(this.windowTimer);
    this.windowTimer = null;
    this.armStall();
  }

  private armStall(): void {
    this.stallTimer ??= setTimeout(() => this.silent.set(true), STALL_MS);
  }

  private async ask(forced = false): Promise<void> {
    if (!this.watching || this.asking) {
      return;
    }
    const session = this.session;
    this.asking = true;
    try {
      const ready = await this.probe();
      if (session !== this.session) {
        return;
      }
      if (ready) {
        if (this.down) {
          await this.settle();
        }
        return;
      }
      this.markFailed();
      if (forced || this.silent()) {
        await this.settle();
      }
    } finally {
      if (session === this.session) {
        this.asking = false;
      }
    }
  }

  private async settle(): Promise<void> {
    if (!this.shown()) {
      this.end();
      return;
    }
    if (this.refetching) {
      return;
    }
    const session = this.session;
    this.refetching = true;
    const reach = await this.reach();
    if (session !== this.session) {
      return;
    }
    this.refetching = false;
    if (reach === 'silent') {
      return;
    }
    this.returned.next();
    this.end();
  }

  private async reach(): Promise<Reach> {
    try {
      await this.boot.refresh();
      return 'ok';
    } catch (error: unknown) {
      return error instanceof KeelCallError ? 'answered' : 'silent';
    }
  }

  private end(): void {
    this.stop(this.ticker);
    this.stop(this.lossTimer);
    this.stop(this.windowTimer);
    this.stop(this.stallTimer);
    this.ticker = null;
    this.lossTimer = null;
    this.windowTimer = null;
    this.stallTimer = null;
    this.watching = false;
    this.failed = false;
    this.dropped = false;
    this.asking = false;
    this.refetching = false;
    this.session += 1;
    this.shown.set(false);
    this.planned.set(false);
    this.silent.set(false);
  }

  private stop(timer: Timer | null): void {
    if (timer !== null) {
      clearTimeout(timer);
    }
  }
}
