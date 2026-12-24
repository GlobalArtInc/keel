import type { HomeLine, HomeRange } from '@globalart/keel/meta';

export type ChartRange = HomeRange;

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

export const CHART_RANGES: readonly ChartRange[] = ['today', 'week', 'month'];

export const RANGE_BUCKET_MS: Readonly<Record<ChartRange, number>> = {
  today: 60_000,
  week: HOUR_MS,
  month: HOUR_MS,
};

export function readingOf(range: ChartRange, lines: readonly HomeLine[]): ChartReading {
  return {
    range,
    lines: lines.map((line) => ({
      key: line.key,
      label: line.label,
      unit: line.unit,
      points: line.points.map((point) => ({ at: Date.parse(point.at), value: point.value })),
    })),
  };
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
