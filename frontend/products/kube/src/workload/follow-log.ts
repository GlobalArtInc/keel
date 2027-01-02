import type { LogLine } from '@globalart/keel/meta';
import type { PhxLogLine } from '@globalart/phoenix-ui/log';
import { Observable, type Subscription } from 'rxjs';

export const RECONNECT_MIN_MS = 1000;
export const RECONNECT_MAX_MS = 30_000;

export type LogPhase = 'live' | 'waiting' | 'broken' | 'ended' | 'refused';

export interface LogAsked {
  previous: boolean;
  until: string | null;
  patient?: boolean;
}

export interface LogFeed {
  retried: Observable<unknown>;
  open(since: string | null): Observable<LogLine>;
  allowed(): Promise<boolean>;
  refusal(note: string): boolean;
  phase(phase: LogPhase): void;
  note(text: string | null): void;
  lasting?(): boolean;
}

export function followLog(
  { previous, until, patient }: LogAsked,
  feed: LogFeed,
): Observable<PhxLogLine> {
  return new Observable<PhxLogLine>((subscriber) => {
    const end = until === null ? null : Date.parse(until);
    const seen = new Set<string>();
    let last: number | null = null;
    let delay = RECONNECT_MIN_MS;
    let source: Subscription | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let stopped = false;
    let attempt = 0;
    let shown: LogPhase | null = null;
    let noted = false;

    const show = (phase: LogPhase): void => {
      if (phase !== shown) {
        shown = phase;
        feed.phase(phase);
      }
    };

    const connectIn = (pause: number): void => {
      timer = setTimeout(() => {
        timer = null;
        connect();
      }, pause);
    };

    const retry = (): void => {
      show('waiting');
      connectIn(delay);
      delay = Math.min(delay * 2, RECONNECT_MAX_MS);
    };

    const connect = (): void => {
      let resumed = last !== null;
      let skipped = false;
      let broken = false;
      let refused = false;
      let hushed = false;
      const mine = ++attempt;
      if (last === null) {
        show('live');
      }
      source = feed.open(last === null ? null : new Date(last).toISOString()).subscribe({
        next: (line) => {
          if (patient && line.level === 'debug') {
            hushed = true;
            return;
          }
          const told = { at: line.at ?? null, text: line.text };
          if (line.level !== 'info') {
            if (line.level === 'error') {
              broken = true;
              refused = feed.refusal(line.text);
              noted = true;
              feed.note(line.text);
            } else if (skipped) {
              return;
            }
            subscriber.next({ ...told, level: line.level });
            return;
          }
          show('live');
          const at = line.at ? Date.parse(line.at) : null;
          skipped =
            resumed &&
            at !== null &&
            last !== null &&
            (at < last || (at === last && seen.has(line.text)));
          if (skipped) {
            return;
          }
          if (noted) {
            noted = false;
            feed.note(null);
          }
          if (at !== null) {
            if (end !== null && at > end) {
              source?.unsubscribe();
              show('ended');
              return;
            }
            if (last === null || at > last) {
              resumed = false;
              seen.clear();
              last = at;
            }
            if (at === last) {
              seen.add(line.text);
            }
          }
          delay = RECONNECT_MIN_MS;
          subscriber.next({ ...told, level: null });
        },
        complete: () => {
          if (refused) {
            show('broken');
          } else if (broken && !previous) {
            retry();
          } else if (hushed) {
            connectIn(RECONNECT_MIN_MS);
          } else if (patient && feed.lasting?.()) {
            retry();
          } else {
            show('ended');
          }
        },
        error: () => {
          show('waiting');
          void feed.allowed().then((allowed) => {
            if (stopped || mine !== attempt) {
              return;
            }
            if (allowed) {
              retry();
            } else {
              show('refused');
            }
          });
        },
      });
    };

    const halt = (): void => {
      source?.unsubscribe();
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    };

    const again = feed.retried.subscribe(() => {
      halt();
      delay = RECONNECT_MIN_MS;
      connect();
    });

    feed.note(null);
    connect();
    return () => {
      stopped = true;
      again.unsubscribe();
      halt();
    };
  });
}
