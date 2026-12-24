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
  const options: Intl.RelativeTimeFormatOptions = { numeric: 'auto', style: 'narrow' };
  let format: Intl.RelativeTimeFormat;
  try {
    format = new Intl.RelativeTimeFormat(locale, options);
  } catch {
    format = new Intl.RelativeTimeFormat('en', options);
  }
  if (seconds < 45) {
    return format.format(0, 'second');
  }
  const [unit, size] = STEPS.find(([, step]) => seconds >= step) ?? STEPS[4];
  return format.format(-Math.floor(seconds / size), unit);
}
