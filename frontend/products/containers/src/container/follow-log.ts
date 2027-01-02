import type { LogLine } from '@globalart/keel/meta';
import type { PhxLogLine } from '@globalart/phoenix-ui/log';
import { Observable, type Subscription } from 'rxjs';

export const RECONNECT_MIN_MS = 1000;
export const RECONNECT_MAX_MS = 30_000;

export type LogPhase = 'live' | 'waiting' | 'ended' | 'refused';

export type LogVerdict = 'again' | 'moved' | 'refused';

export interface LogParams {
  id: string;
  since?: string;
}

export interface LogFeed {
  retried: Observable<unknown>;
  open(params: LogParams): Observable<LogLine>;
  verdict(): Promise<LogVerdict>;
  moved(): void;
  phase(phase: LogPhase): void;
  note(text: string | null): void;
}

export function followLog(
  asked: LogParams,
  until: string | null,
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

    const retry = (): void => {
      show('waiting');
      timer = setTimeout(() => {
        timer = null;
        connect();
      }, delay);
      delay = Math.min(delay * 2, RECONNECT_MAX_MS);
    };

    const connect = (): void => {
      let resumed = last !== null;
      let broken = false;
      const mine = ++attempt;
      if (last === null) {
        show('live');
      }
      const params = last === null ? asked : { ...asked, since: new Date(last).toISOString() };
      const ask = (): void => {
        show('waiting');
        void feed.verdict().then((verdict) => {
          if (stopped || mine !== attempt) {
            return;
          }
          if (verdict === 'again') {
            retry();
          } else if (verdict === 'moved') {
            show('ended');
            feed.moved();
          } else {
            show('refused');
          }
        });
      };
      source = feed.open(params).subscribe({
        next: (line) => {
          if (line.level === 'warn') {
            broken = true;
            noted = true;
            feed.note(line.text);
            return;
          }
          show('live');
          const at = line.at ? Date.parse(line.at) : null;
          const key = `${line.level} ${line.text}`;
          if (
            resumed &&
            at !== null &&
            last !== null &&
            (at < last || (at === last && seen.has(key)))
          ) {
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
              seen.add(key);
            }
          }
          delay = RECONNECT_MIN_MS;
          subscriber.next({
            at: line.at ?? null,
            text: line.text,
            level: line.level === 'error' ? 'error' : null,
          });
        },
        complete: () => {
          if (broken) {
            ask();
          } else {
            show('ended');
          }
        },
        error: ask,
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
      if (shown === 'ended') {
        show('live');
      }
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
