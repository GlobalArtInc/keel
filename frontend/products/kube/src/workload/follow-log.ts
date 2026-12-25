import type { KeelLogLine } from '@globalart/keel/log';
import type { LogLine } from '@globalart/keel/meta';
import { Observable, type Subscription } from 'rxjs';

export const RECONNECT_MIN_MS = 1000;
export const RECONNECT_MAX_MS = 30_000;

export type LogPhase = 'live' | 'broken' | 'ended' | 'refused';

export interface LogParams {
  id: string;
  pod: string;
  container: string;
  previous: boolean;
  since?: string;
}

export interface LogFeed {
  open(params: LogParams): Observable<LogLine>;
  allowed(): Promise<boolean>;
  refusal(note: string): boolean;
  phase(phase: LogPhase): void;
}

export function followLog(
  asked: LogParams,
  until: string | null,
  feed: LogFeed,
): Observable<KeelLogLine> {
  return new Observable<KeelLogLine>((subscriber) => {
    const end = until === null ? null : Date.parse(until);
    const seen = new Set<string>();
    let last: number | null = null;
    let delay = RECONNECT_MIN_MS;
    let source: Subscription | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let stopped = false;

    const retry = (): void => {
      timer = setTimeout(() => {
        timer = null;
        connect();
      }, delay);
      delay = Math.min(delay * 2, RECONNECT_MAX_MS);
    };

    const connect = (): void => {
      let resumed = last !== null;
      let skipped = false;
      let broken = false;
      let refused = false;
      feed.phase('live');
      const params = last === null ? asked : { ...asked, since: new Date(last).toISOString() };
      source = feed.open(params).subscribe({
        next: (line) => {
          const told = { time: line.at ?? null, text: line.text };
          if (line.level !== 'info') {
            if (line.level === 'error') {
              broken = true;
              refused = feed.refusal(line.text);
            } else if (skipped) {
              return;
            }
            subscriber.next({ ...told, level: line.level });
            return;
          }
          const at = line.at ? Date.parse(line.at) : null;
          skipped =
            resumed &&
            at !== null &&
            last !== null &&
            (at < last || (at === last && seen.has(line.text)));
          if (skipped) {
            return;
          }
          if (at !== null) {
            if (end !== null && at > end) {
              source?.unsubscribe();
              feed.phase('ended');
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
            feed.phase('broken');
          } else if (broken && !asked.previous) {
            feed.phase('broken');
            retry();
          } else {
            feed.phase('ended');
          }
        },
        error: () => {
          feed.phase('broken');
          void feed.allowed().then((allowed) => {
            if (stopped) {
              return;
            }
            if (allowed) {
              retry();
            } else {
              feed.phase('refused');
            }
          });
        },
      });
    };

    connect();
    return () => {
      stopped = true;
      source?.unsubscribe();
      if (timer !== null) {
        clearTimeout(timer);
      }
    };
  });
}
