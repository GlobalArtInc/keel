export type ChartRange = 'today' | 'week' | 'month';
export type ChartResolution = 'raw' | 'hour';

export interface RangeSpec {
  resolution: ChartResolution;
  spanMs: number;
  bucketMs: number;
}

export interface ChartPoint {
  at: number;
  value: number;
}

export interface ChartLine {
  key: string;
  label: string;
  unit: string;
  points: ChartPoint[];
}

export interface ChartReading {
  range: ChartRange;
  lines: ChartLine[];
}

export interface AlignedLines {
  times: number[];
  values: number[][];
}

const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;

export const CHART_RANGES: readonly ChartRange[] = ['today', 'week', 'month'];
export const DEFAULT_RANGE: ChartRange = 'today';

export const RANGES: Readonly<Record<ChartRange, RangeSpec>> = {
  today: { resolution: 'raw', spanMs: DAY_MS, bucketMs: 60_000 },
  week: { resolution: 'hour', spanMs: 7 * DAY_MS, bucketMs: HOUR_MS },
  month: { resolution: 'hour', spanMs: 30 * DAY_MS, bucketMs: HOUR_MS },
};

export function pointsOf(data: unknown): ChartPoint[] {
  const points = typeof data === 'object' && data !== null ? Reflect.get(data, 'points') : null;
  if (!Array.isArray(points)) {
    return [];
  }
  return points.flatMap((point: unknown): ChartPoint[] => {
    if (typeof point !== 'object' || point === null) {
      return [];
    }
    const at = Date.parse(String(Reflect.get(point, 'at')));
    const value = Reflect.get(point, 'value');
    return Number.isFinite(at) && typeof value === 'number' ? [{ at, value }] : [];
  });
}

export function unitOf(data: unknown): string {
  const unit = typeof data === 'object' && data !== null ? Reflect.get(data, 'unit') : null;
  return typeof unit === 'string' ? unit : '';
}

export function alignLines(lines: readonly ChartLine[], bucketMs: number): AlignedLines {
  const seen = new Set<number>();
  const bucketed = lines.map((line) => {
    const byBucket = new Map<number, number>();
    for (const point of line.points) {
      const bucket = Math.floor(point.at / bucketMs) * bucketMs;
      byBucket.set(bucket, point.value);
      seen.add(bucket);
    }
    return byBucket;
  });
  const times = [...seen].sort((a, b) => a - b);
  const values = bucketed.map((byBucket) => {
    let last: number | null = null;
    const filled = times.map((time) => {
      last = byBucket.get(time) ?? last;
      return last;
    });
    const first = filled.find((value) => value !== null) ?? 0;
    return filled.map((value) => value ?? first);
  });
  return { times, values };
}

export const MAX_PLOT_POINTS = 240;

export function thinned(lines: AlignedLines, max: number): AlignedLines {
  const count = lines.times.length;
  if (count <= max) {
    return lines;
  }
  const stride = Math.ceil(count / max);
  const times: number[] = [];
  for (let start = 0; start < count; start += stride) {
    times.push(lines.times[Math.min(start + stride, count) - 1] ?? 0);
  }
  const values = lines.values.map((line) => {
    const kept: number[] = [];
    for (let start = 0; start < count; start += stride) {
      kept.push(Math.max(...line.slice(start, start + stride)));
    }
    return kept;
  });
  return { times, values };
}

export interface LineSummary {
  label: string;
  last: number;
  min: number;
  max: number;
}

export function summaryOf(label: string, values: readonly number[]): LineSummary | null {
  if (values.length === 0) {
    return null;
  }
  return {
    label,
    last: values[values.length - 1] ?? 0,
    min: Math.min(...values),
    max: Math.max(...values),
  };
}

const FRACTION = /[.,]\d{1,2}(?!\d)/;

export function isFractionLabel(label: string): boolean {
  return FRACTION.test(label);
}
