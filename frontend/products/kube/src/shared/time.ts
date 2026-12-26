import type { KeelDates } from '@globalart/keel/client';

export const TIME: Intl.DateTimeFormatOptions = {
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
};
export const DATE: Intl.DateTimeFormatOptions = { month: 'short', day: 'numeric' };

export function today(iso: string, dates: KeelDates): boolean {
  return dates.dayFilter(iso) === dates.dayFilter(new Date());
}

export function moment(iso: string, dates: KeelDates): string {
  return today(iso, dates) ? dates.format(iso, TIME) : dates.format(iso, { ...DATE, ...TIME });
}
