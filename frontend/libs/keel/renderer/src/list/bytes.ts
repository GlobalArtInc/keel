import { lookup, type Messages } from '@globalart/keel/meta';
import { numberFormatter } from '../intl';

const UNITS = ['b', 'kib', 'mib', 'gib', 'tib'] as const;
const STEP = 1024;
const WHOLE_FROM = 100;
const UNIT_KEY = 'keel.unit';

export interface BytesWords {
  messages: Messages;
  locale: string;
}

export function bytesText(value: unknown, words: BytesWords): string {
  if (value === null || value === undefined) {
    return '';
  }
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) {
    return String(value);
  }
  let amount = Math.round(value);
  let unit = 0;
  while (amount >= STEP && unit < UNITS.length - 1) {
    amount /= STEP;
    unit += 1;
  }
  const places = unit === 0 || Math.round(amount * 10) / 10 >= WHOLE_FROM ? 0 : 1;
  const key = `${UNIT_KEY}.${UNITS[unit]}`;
  return `${decimalOf(amount, places, words.locale)} ${lookup(words.messages, key) ?? key}`;
}

export function widestBytes(): number[] {
  return UNITS.map((_, unit) => (STEP - 1) * STEP ** unit);
}

function decimalOf(value: number, places: number, locale: string): string {
  const options: Intl.NumberFormatOptions & { roundingMode: 'halfEven' } = {
    minimumFractionDigits: places,
    maximumFractionDigits: places,
    useGrouping: false,
    roundingMode: 'halfEven',
  };
  try {
    return numberFormatter(locale, options).format(value);
  } catch {
    return value.toFixed(places);
  }
}
