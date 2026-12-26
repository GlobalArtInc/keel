import { UTC } from '@globalart/keel/client';

const formatters = new Map<string, unknown>();
const zones = new Map<string, string>();

function held<T>(kind: string, locale: string | undefined, options: object, make: () => T): T {
  const key = JSON.stringify([kind, locale, options]);
  let found = formatters.get(key) as T | undefined;
  if (found === undefined) {
    found = make();
    formatters.set(key, found);
  }
  return found;
}

export function dateFormatter(
  locale: string | undefined,
  options: Intl.DateTimeFormatOptions,
): Intl.DateTimeFormat {
  return held('date', locale, options, () => new Intl.DateTimeFormat(locale, options));
}

export function numberFormatter(
  locale: string,
  options: Intl.NumberFormatOptions = {},
): Intl.NumberFormat {
  return held('number', locale, options, () => new Intl.NumberFormat(locale, options));
}

export function relativeFormatter(
  locale: string,
  options: Intl.RelativeTimeFormatOptions,
): Intl.RelativeTimeFormat {
  return held('relative', locale, options, () => new Intl.RelativeTimeFormat(locale, options));
}

export function usableZone(zone: string): string {
  let found = zones.get(zone);
  if (found === undefined) {
    try {
      new Intl.DateTimeFormat(undefined, { timeZone: zone });
      found = zone;
    } catch {
      found = UTC;
    }
    zones.set(zone, found);
  }
  return found;
}
