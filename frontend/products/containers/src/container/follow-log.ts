import type { LogLine } from '@globalart/keel/meta';
import type { PhxLogLine } from '@globalart/phoenix-ui/log';
import { Observable, type Subscription } from 'rxjs';

export const RECONNECT_MIN_MS = 1000;
export const RECONNECT_MAX_MS = 30_000;
export const SETTLED_MS = 5000;
export const SILENCE_MS = 3000;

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
    let silence: ReturnType<typeof setTimeout> | null = null;
    let hurry = 0;
    let stopped = false;
    let attempt = 0;
    let shown: LogPhase | null = null;
    let noted = false;

    const answered = (): void => {
      if (silence !== null) {
        clearTimeout(silence);
        silence = null;
      }
    };

    const show = (phase: LogPhase): void => {
      answered();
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

    const reopen = (lasted: number): void => {
      const early = lasted < SETTLED_MS;
      const pause = early ? hurry : 0;
      hurry = early ? Math.min(hurry * 2 || RECONNECT_MIN_MS, RECONNECT_MAX_MS) : 0;
      delay = RECONNECT_MIN_MS;
      if (pause === 0) {
        connect();
      } else {
        connectIn(pause);
      }
    };

    const connect = (): void => {
      let resumed = last !== null;
      let broken = false;
      const mine = ++attempt;
      const opened = Date.now();
      let fed = false;
      if (last === null) {
        show('live');
      }
      const params = last === null ? asked : { ...asked, since: new Date(last).toISOString() };
      const ask = (resume: () => void): void => {
        void feed.verdict().then((verdict) => {
          if (stopped || mine !== attempt) {
            return;
          }
          if (verdict === 'again') {
            resume();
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
          fed = true;
          delay = RECONNECT_MIN_MS;
          subscriber.next({
            at: line.at ?? null,
            text: line.text,
            level: line.level === 'error' ? 'error' : null,
          });
        },
        complete: () => {
          if (broken) {
            show('waiting');
            ask(retry);
          } else {
            show('ended');
          }
        },
        error: () => {
          const lasted = Date.now() - opened;
          const quiet = !broken && (fed || lasted >= SETTLED_MS);
          if (!quiet) {
            show('waiting');
            ask(retry);
            return;
          }
          if (last !== null) {
            silence = setTimeout(() => show('waiting'), SILENCE_MS);
          }
          ask(() => reopen(lasted));
        },
      });
    };

    const halt = (): void => {
      answered();
      source?.unsubscribe();
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    };

    const again = feed.retried.subscribe(() => {
      halt();
      delay = RECONNECT_MIN_MS;
      hurry = 0;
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
