import { NgZone, effect, inject, signal, type Signal } from '@angular/core';
import type { Column } from '@globalart/keel/meta';
import type { PhxAgeFormat } from '@globalart/phoenix-ui';
import { relativeFormatter } from '../intl';

export const RELATIVE_TICK_MS = 30_000;

const STEPS: readonly (readonly [Intl.RelativeTimeFormatUnit, number])[] = [
  ['year', 31_536_000],
  ['month', 2_592_000],
  ['day', 86_400],
  ['hour', 3600],
  ['minute', 60],
];

export function relativeText(now: number, then: number, locale: string): string {
  const seconds = Math.max(0, Math.floor((now - then) / 1000));
  const options: Intl.RelativeTimeFormatOptions = { numeric: 'auto', style: 'short' };
  let format: Intl.RelativeTimeFormat;
  try {
    format = relativeFormatter(locale, options);
  } catch {
    format = relativeFormatter('en', options);
  }
  if (seconds < 45) {
    return format.format(0, 'second');
  }
  const [unit, size] = STEPS.find(([, step]) => seconds >= step) ?? STEPS[4];
  return format.format(-Math.floor(seconds / size), unit);
}

const ageFormats = new Map<string, PhxAgeFormat>();

export function ageFormatOf(locale: string): PhxAgeFormat {
  let found = ageFormats.get(locale);
  if (found === undefined) {
    found = (then, now) => relativeText(now, then, locale);
    ageFormats.set(locale, found);
  }
  return found;
}

export function isRelative(column: Column): boolean {
  return column.type === 'datetime' && column.relative === true;
}

export function dateOf(value: unknown): Date | null {
  if (typeof value !== 'string' && typeof value !== 'number' && !(value instanceof Date)) {
    return null;
  }
  const date = value instanceof Date ? value : new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function relativeClock(active: Signal<boolean>): Signal<number> {
  const zone = inject(NgZone);
  const now = signal(Date.now());
  effect((onCleanup) => {
    if (!active()) {
      return;
    }
    now.set(Date.now());
    const timer = zone.runOutsideAngular(() =>
      setInterval(() => zone.run(() => now.set(Date.now())), RELATIVE_TICK_MS),
    );
    onCleanup(() => clearInterval(timer));
  });
  return now.asReadonly();
}
