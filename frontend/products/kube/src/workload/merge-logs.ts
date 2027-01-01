import type { KeelLogLine } from '@globalart/keel/log';
import { Observable, Subscription } from 'rxjs';
import type { LogPhase } from './follow-log';
import { podLabels } from './format';

export const QUIET_MS = 300;
export const FIRST_MAX_MS = 2000;
export const BATCH_MS = 250;
export const STREAMS_MAX = 20;
export const STREAMS_HTTP1 = 4;

const TAIL_ALL = 1500;
const TAIL_POD_MAX = 500;
const SINCE_ALL = 10_000;
const SINCE_POD_MAX = 5000;

export interface MergedReport {
  phase(phase: LogPhase): void;
  note(text: string | null): void;
}

export type MergedFeed = (report: MergedReport) => Observable<KeelLogLine>;

export interface MergedState {
  phase: LogPhase;
  note: string | null;
}

export interface MergeHost {
  limit: number;
  state(state: MergedState): void;
  interrupted(): void;
}

interface Followed {
  phase: LogPhase;
  note: string | null;
  noted: number;
  gone: boolean;
  answered: boolean;
  time: number;
  subscription: Subscription;
}

interface Held {
  at: number;
  line: KeelLogLine;
}

type Timer = ReturnType<typeof setTimeout> | undefined;

export function streamLimit(): number {
  const [entry] = (globalThis.performance?.getEntriesByType?.('navigation') ??
    []) as PerformanceNavigationTiming[];
  return entry?.nextHopProtocol?.startsWith('http/1') ? STREAMS_HTTP1 : STREAMS_MAX;
}

export function tailOf(streams: number, since: string | null): number | null {
  if (streams < 2) {
    return null;
  }
  return since === null
    ? Math.min(TAIL_POD_MAX, Math.ceil(TAIL_ALL / streams))
    : Math.min(SINCE_POD_MAX, Math.ceil(SINCE_ALL / streams));
}

function summed(phases: readonly LogPhase[]): LogPhase {
  const found = (['live', 'waiting', 'broken'] as const).find((phase) => phases.includes(phase));
  if (found !== undefined) {
    return found;
  }
  return phases.length > 0 && phases.every((phase) => phase === 'refused') ? 'refused' : 'ended';
}

export function mergeLogs(
  pods$: Observable<readonly string[]>,
  open: (pod: string, streams: number) => MergedFeed,
  host: MergeHost,
): Observable<readonly KeelLogLine[]> {
  return new Observable<readonly KeelLogLine[]>((subscriber) => {
    const followed = new Map<string, Followed>();
    const names = new Set<string>();
    let listed: readonly string[] = [];
    let held: Held[] = [];
    let first = true;
    let quiet: Timer;
    let batch: Timer;
    let sweeping: Timer;
    let notes = 0;
    let told: MergedState | null = null;

    const flush = (): void => {
      first = false;
      clearTimeout(deadline);
      clearTimeout(quiet);
      clearTimeout(batch);
      batch = undefined;
      if (held.length > 0) {
        const lines = held.sort((one, other) => one.at - other.at).map(({ line }) => line);
        held = [];
        subscriber.next(lines);
      }
    };
    const deadline = setTimeout(flush, FIRST_MAX_MS);

    const settle = (): void => {
      if (!first) {
        return;
      }
      clearTimeout(quiet);
      if (followed.size > 0 && [...followed.values()].every((stream) => stream.answered)) {
        quiet = setTimeout(flush, QUIET_MS);
      }
    };

    const take = (stream: Followed, line: KeelLogLine): void => {
      if (line.time) {
        stream.time = new Date(line.time).getTime() || stream.time;
      }
      held.push({ at: stream.time, line });
      stream.answered = true;
      if (first) {
        settle();
      } else {
        batch ??= setTimeout(flush, BATCH_MS);
      }
    };

    const tell = (): void => {
      const streams = [...followed.values()];
      const phase = summed(streams.map((stream) => stream.phase));
      const latest = streams
        .filter((stream) => stream.note !== null)
        .sort((one, other) => other.noted - one.noted)[0];
      const note = phase === 'live' ? null : (latest?.note ?? null);
      if (told?.phase !== phase || told.note !== note) {
        told = { phase, note };
        host.state(told);
      }
    };

    const start = (pod: string, streams: number): void => {
      const source = podLabels([...names]).get(pod) ?? pod;
      const stream: Followed = {
        phase: 'live',
        note: null,
        noted: 0,
        gone: false,
        answered: false,
        time: 0,
        subscription: new Subscription(),
      };
      followed.set(pod, stream);
      const lines = open(
        pod,
        streams,
      )({
        phase: (phase) => {
          stream.phase = phase;
          if (!stream.answered && phase !== 'live') {
            stream.answered = true;
            settle();
          }
          if (phase === 'waiting' || phase === 'broken' || phase === 'ended') {
            host.interrupted();
          }
          if (stream.gone && phase !== 'live') {
            sweeping ??= setTimeout(sweep);
          }
          tell();
        },
        note: (text) => {
          stream.note = text;
          stream.noted = ++notes;
          tell();
        },
      });
      stream.subscription.add(
        lines.subscribe({
          next: (line) => take(stream, { ...line, source }),
          error: (error: unknown) => subscriber.error(error),
        }),
      );
    };

    const sweep = (): void => {
      clearTimeout(sweeping);
      sweeping = undefined;
      for (const [pod, stream] of followed) {
        if (stream.gone && stream.phase !== 'live') {
          stream.subscription.unsubscribe();
          followed.delete(pod);
        }
      }
      const streams = Math.min(listed.length, host.limit);
      for (const pod of listed) {
        if (followed.size >= host.limit) {
          break;
        }
        if (!followed.has(pod)) {
          start(pod, streams);
        }
      }
      settle();
      tell();
    };

    const watched = pods$.subscribe((pods) => {
      listed = pods;
      pods.forEach((pod) => names.add(pod));
      followed.forEach((stream, pod) => (stream.gone = !pods.includes(pod)));
      sweep();
    });

    return () => {
      watched.unsubscribe();
      followed.forEach((stream) => stream.subscription.unsubscribe());
      followed.clear();
      clearTimeout(deadline);
      clearTimeout(quiet);
      clearTimeout(batch);
      clearTimeout(sweeping);
    };
  });
}
