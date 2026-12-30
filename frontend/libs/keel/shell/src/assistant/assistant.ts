import type { Row } from '@globalart/keel/renderer';

export const ASSISTANT_LIST = 'auth.assistant.list';
export const ASSISTANT_CREATE = 'auth.assistant.create';
export const ASSISTANT_OPTIONS = 'auth.assistant.options';
export const ASSISTANT_STATE = 'auth.assistant.state';
export const ASSISTANT_SWITCH = 'keel.assistant.enabled';
export const ASSISTANT_PATH = '/mcp';
export const TOKEN_REVOKE = 'auth.token.revoke';
export const AUDIT_LIST = 'audit.list';
export const PRINCIPAL_CREATE = 'keel.principal.create';
export const LIFETIMES: readonly number[] = [7, 30, 90, 365];
export const DEFAULT_DAYS = 90;
export const DEFAULT_DAYS_WITH_RIGHTS = 30;
export const MAX_DAYS = 365;
export const SOON_DAYS = 7;

const DAY_MS = 86_400_000;
const CLOCK_MARGIN_MS = 300_000;
const HOST_PREFIX_V4 = '/32';
const HOST_PREFIX_V6 = '/128';

export type AssistantRight = 'read' | 'change' | 'remove';
export type RightColor = 'default' | 'warning' | 'danger';
export type ExpiryState = 'valid' | 'soon' | 'expired';

export interface Expiry {
  days: number;
  state: ExpiryState;
}

export interface IssuedToken {
  token: string;
  name: string;
  user: string;
  rights: readonly AssistantRight[];
  expiresAt: string;
  nets: readonly string[];
}

export const RIGHT_COLORS: Readonly<Record<AssistantRight, RightColor>> = {
  read: 'default',
  change: 'warning',
  remove: 'danger',
};

export function rightsOf(change: boolean, remove: boolean): AssistantRight[] {
  const rights: AssistantRight[] = ['read'];
  if (change) {
    rights.push('change');
  }
  if (remove) {
    rights.push('remove');
  }
  return rights;
}

export function textOf(row: Row, key: string): string | null {
  const value = row[key];
  return typeof value === 'string' && value !== '' ? value : null;
}

export function netsOf(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((entry): entry is string => typeof entry === 'string')
    : [];
}

export function shownNet(net: string): string {
  const host = net.includes(':') ? HOST_PREFIX_V6 : HOST_PREFIX_V4;
  return net.endsWith(host) ? net.slice(0, -host.length) : net;
}

export function onlyAddresses(nets: readonly string[]): boolean {
  return nets.every((net) => !shownNet(net).includes('/'));
}

export function expiryAfter(now: Date, days: number): string {
  const span = Math.min(days * DAY_MS, MAX_DAYS * DAY_MS - CLOCK_MARGIN_MS);
  return new Date(now.getTime() + span).toISOString().replace(/\.\d{3}Z$/, 'Z');
}

export function expiryOf(expiresAt: string, now: Date): Expiry {
  const left = new Date(expiresAt).getTime() - now.getTime();
  if (left <= 0) {
    return { days: 0, state: 'expired' };
  }
  const days = Math.ceil(left / DAY_MS);
  return { days, state: days <= SOON_DAYS ? 'soon' : 'valid' };
}

export function inDays(locale: string, days: number): string {
  return new Intl.RelativeTimeFormat(locale, { numeric: 'always' }).format(days, 'day');
}

export function daysLabel(locale: string, days: number): string {
  return new Intl.NumberFormat(locale, {
    style: 'unit',
    unit: 'day',
    unitDisplay: 'long',
  }).format(days);
}

export function addressOf(origin: string): string {
  return `${origin}${ASSISTANT_PATH}`;
}

export function configurationOf(address: string, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        keel: { type: 'http', url: address, headers: { Authorization: `Bearer ${token}` } },
      },
    },
    null,
    2,
  );
}

export function auditSearchOf(id: string): string {
  return `assistant:${id}`;
}
