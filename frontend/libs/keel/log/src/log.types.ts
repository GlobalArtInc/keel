export type KeelLogLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error';

export interface KeelLogLine {
  time?: string | number | Date | null;
  source?: string | null;
  level?: KeelLogLevel | null;
  text: string;
}

export type KeelLogState = 'live' | 'waiting' | 'ended' | 'broken';

export type KeelLogPeriodKind = 'tail' | 'quarter' | 'hour' | 'day' | 'custom';

export type KeelLogPeriod =
  | { kind: 'tail' | 'quarter' | 'hour' | 'day' }
  | { kind: 'custom'; from: string; to: string | null };

export type KeelLogFilter = 'all' | 'warn' | 'error';
