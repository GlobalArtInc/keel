import type { KeelLogLine } from '@globalart/keel/log';
import type { LogLine } from '@globalart/keel/meta';
import { BehaviorSubject, Subject, type Subscription } from 'rxjs';
import { RECONNECT_MIN_MS, followLog, type LogPhase } from './workload/follow-log';
import { podLabels } from './workload/format';
import {
  BATCH_MS,
  FIRST_MAX_MS,
  QUIET_MS,
  STREAMS_HTTP1,
  STREAMS_MAX,
  mergeLogs,
  streamLimit,
  tailOf,
  type MergedReport,
  type MergedState,
} from './workload/merge-logs';

interface Pod {
  name: string;
  report: MergedReport;
  lines: Subject<KeelLogLine>;
}

function at(second: number, text: string): KeelLogLine {
  return { time: `2026-12-25T17:00:0${second}Z`, text };
}

function merge(names: string[], limit = STREAMS_MAX) {
  const pods = new BehaviorSubject<readonly string[]>(names);
  const opened: Pod[] = [];
  const batches: string[][] = [];
  const states: MergedState[] = [];
  const interrupted = jest.fn();
  const subscription: Subscription = mergeLogs(
    pods,
    (name) => (report) => {
      const lines = new Subject<KeelLogLine>();
      opened.push({ name, report, lines });
      report.phase('live');
      return lines;
    },
    { limit, state: (state) => states.push(state), interrupted },
  ).subscribe((batch) => batches.push(batch.map((line) => `${line.source} ${line.text}`)));
  const pod = (name: string): Pod => {
    const found = opened.filter((candidate) => candidate.name === name).at(-1);
    if (found === undefined) {
      throw new Error(`${name} was not opened`);
    }
    return found;
  };
  const order = () => opened.map((candidate) => candidate.name);
  return { pods, pod, opened: order, batches, states, interrupted, subscription };
}

describe('the merged log of pods', () => {
  beforeEach(() => jest.useFakeTimers());

  afterEach(() => jest.useRealTimers());

  it('gives the first lines as one batch in the order of time', () => {
    const { pod, batches } = merge(['shop-api-a1', 'shop-api-b2']);

    pod('shop-api-a1').lines.next(at(3, 'third'));
    pod('shop-api-a1').lines.next({ time: null, text: 'its tail' });
    jest.advanceTimersByTime(QUIET_MS - 1);
    pod('shop-api-b2').lines.next(at(1, 'first'));
    pod('shop-api-b2').lines.next(at(3, 'same moment'));
    jest.advanceTimersByTime(QUIET_MS - 1);
    expect(batches).toEqual([]);
    jest.advanceTimersByTime(1);

    expect(batches).toEqual([['b2 first', 'a1 third', 'a1 its tail', 'b2 same moment']]);
  });

  it('starts the quiet pause of the first batch when every pod has answered', () => {
    const { pod, batches } = merge(['shop-api-a1', 'shop-api-b2']);

    pod('shop-api-a1').lines.next(at(2, 'early answer'));
    jest.advanceTimersByTime(QUIET_MS * 3);
    pod('shop-api-b2').report.phase('ended');
    jest.advanceTimersByTime(QUIET_MS - 1);
    expect(batches).toEqual([]);
    jest.advanceTimersByTime(1);

    expect(batches).toEqual([['a1 early answer']]);
  });

  it('does not hold the first batch for a silent pod longer than two seconds', () => {
    const { pod, batches } = merge(['shop-api-a1', 'shop-api-b2']);

    pod('shop-api-a1').lines.next(at(2, 'alone'));
    jest.advanceTimersByTime(FIRST_MAX_MS - 1);
    expect(batches).toEqual([]);
    jest.advanceTimersByTime(1);

    expect(batches).toEqual([['a1 alone']]);
  });

  it('waits no longer than two seconds for the first batch', () => {
    const { pod, batches } = merge(['shop-api-a1']);

    for (let passed = 0; passed < FIRST_MAX_MS; passed += 200) {
      pod('shop-api-a1').lines.next(at(1, 'again'));
      jest.advanceTimersByTime(200);
    }

    expect(batches).toHaveLength(1);
  });

  it('joins a new pod to the same log', () => {
    const { pods, pod, opened, batches } = merge(['shop-api-a1']);
    jest.advanceTimersByTime(FIRST_MAX_MS);

    pods.next(['shop-api-a1', 'shop-api-b2']);
    pod('shop-api-b2').lines.next(at(2, 'later'));
    pod('shop-api-a1').lines.next(at(1, 'earlier'));
    jest.advanceTimersByTime(BATCH_MS);

    expect(opened()).toEqual(['shop-api-a1', 'shop-api-b2']);
    expect(batches).toEqual([['a1 earlier', 'b2 later']]);
  });

  it('reads a pod that left to the end and opens it only when it is back', () => {
    const { pods, pod, opened, batches } = merge(['shop-db-0', 'shop-db-1']);
    const left = pod('shop-db-0');

    pods.next(['shop-db-1']);
    expect(left.lines.observed).toBe(true);
    left.lines.next(at(1, 'last words'));
    left.report.phase('ended');
    jest.advanceTimersByTime(FIRST_MAX_MS);

    expect(left.lines.observed).toBe(false);
    expect(batches).toEqual([['shop-db-0 last words']]);
    pods.next(['shop-db-1']);
    expect(opened()).toHaveLength(2);
    pods.next(['shop-db-0', 'shop-db-1']);
    expect(opened()).toEqual(['shop-db-0', 'shop-db-1', 'shop-db-0']);
  });

  it('follows no more pods than the limit and takes the next into a freed place', () => {
    const { pods, pod, opened } = merge(['shop-db-0', 'shop-db-1', 'shop-db-2'], 2);

    expect(opened()).toEqual(['shop-db-0', 'shop-db-1']);
    pod('shop-db-0').report.phase('ended');
    jest.runOnlyPendingTimers();
    expect(opened()).toHaveLength(2);
    pods.next(['shop-db-1', 'shop-db-2']);

    expect(opened()).toEqual(['shop-db-0', 'shop-db-1', 'shop-db-2']);
  });

  it('sums the states up and tells a reason only when no pod is live', () => {
    const { pod, states, interrupted } = merge(['shop-db-0', 'shop-db-1']);
    const [first, second] = [pod('shop-db-0').report, pod('shop-db-1').report];
    const last = () => states.at(-1);
    const phases = (one: LogPhase, other: LogPhase) => {
      first.phase(one);
      second.phase(other);
      return last()?.phase;
    };

    first.note('gone');
    expect(last()).toEqual({ phase: 'live', note: null });
    expect(phases('ended', 'live')).toBe('live');
    expect(phases('ended', 'waiting')).toBe('waiting');
    expect(phases('broken', 'ended')).toBe('broken');
    expect(phases('refused', 'refused')).toBe('refused');
    expect(phases('refused', 'ended')).toBe('ended');
    expect(last()?.note).toBe('gone');
    expect(interrupted).toHaveBeenCalled();
  });

  it('closes every stream and timer when it is let go', () => {
    const { pod, subscription } = merge(['shop-db-0', 'shop-db-1']);
    pod('shop-db-0').lines.next(at(1, 'held'));

    subscription.unsubscribe();

    expect(pod('shop-db-0').lines.observed).toBe(false);
    expect(pod('shop-db-1').lines.observed).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });
});

describe('a quiet stream of a pod', () => {
  afterEach(() => jest.useRealTimers());

  it('is opened again from the last time and does not end', () => {
    jest.useFakeTimers();
    const opened: Subject<LogLine>[] = [];
    const since: (string | null)[] = [];
    const phases: LogPhase[] = [];
    const lines: string[] = [];
    const subscription = followLog(
      { previous: false, until: null, patient: true },
      {
        retried: new Subject<void>(),
        open: (from) => {
          since.push(from);
          opened.push(new Subject<LogLine>());
          return opened[opened.length - 1];
        },
        allowed: () => Promise.resolve(true),
        refusal: () => false,
        phase: (phase) => phases.push(phase),
        note: () => undefined,
      },
    ).subscribe((line) => lines.push(line.text));

    opened[0].next({ at: '2026-12-25T17:00:01Z', level: 'info', text: 'one' });
    opened[0].next({ at: null, level: 'debug', text: 'quiet for a while' });
    opened[0].complete();
    jest.advanceTimersByTime(RECONNECT_MIN_MS);

    expect(since).toEqual([null, '2026-12-25T17:00:01.000Z']);
    expect(phases).toEqual(['live']);
    expect(lines).toEqual(['one']);
    subscription.unsubscribe();
  });
});

describe('the limits of a merged log', () => {
  it('asks each pod for a share of lines', () => {
    const since = '2026-12-25T17:00:00.000Z';

    expect([tailOf(1, null), tailOf(2, null), tailOf(7, null)]).toEqual([null, 500, 215]);
    expect([tailOf(1, since), tailOf(2, since), tailOf(7, since)]).toEqual([null, 5000, 1429]);
  });

  it('takes fewer streams over HTTP/1.1', () => {
    const over = (nextHopProtocol: string) => {
      Object.defineProperty(performance, 'getEntriesByType', {
        configurable: true,
        value: () => [{ nextHopProtocol }],
      });
      return streamLimit();
    };

    expect([over('http/1.1'), over('h2')]).toEqual([STREAMS_HTTP1, STREAMS_MAX]);
    Reflect.deleteProperty(performance, 'getEntriesByType');
  });
});

describe('the short names of pods', () => {
  it('keeps a numbered name whole and takes the end of any other', () => {
    const names = [
      'shop-db-0',
      'shop-inventory-database-12',
      'shop-api-6d9f7c-4kqzt',
      'shop-api-7c4d9b-zq8rt',
      'shop-web-5f6a-zq8rt',
    ];

    expect([...podLabels(names).values()]).toEqual([
      'shop-db-0',
      '…y-database-12',
      '4kqzt',
      '…-7c4d9b-zq8rt',
      '…eb-5f6a-zq8rt',
    ]);
  });
});
