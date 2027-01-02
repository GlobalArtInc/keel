import type { CallOptions, KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';
import {
  CERTIFICATE_POLL_MS,
  LIVE_POLL_MS,
  memoryUsed,
  serviceLimit,
  type AppLimit,
  type AppShown,
  type StackMember,
} from './apps';

export const VOLUME_LIST = 'containers.volume.list';
export const USER_LIST = 'hosting.user.list';
export const REMOVE_DIALOG = 'hosting.app.remove';
export const PASSWORD_DIALOG = 'hosting.app.password';
export const COPIED_KEY = 'keel.log.copied';
export const COPY_FAILED_KEY = 'keel.log.copyFailed';
export const MASKED_VALUE = '***';
export const NOT_FOUND_CODE = 'not_found';
export const UNAVAILABLE_CODE = 'unavailable';
export const NO_VALUE = '—';
export const MAIN_SERVICE = 'web';

export type ShowPhase = 'progress' | 'unremoved' | 'removing' | 'running' | 'kept' | 'other';

export interface WorkRow {
  service: string;
  used: number | null;
  limit: number | null;
}

export function phaseOf({ state, removal }: Pick<AppShown, 'state' | 'removal'>): ShowPhase {
  switch (state) {
    case 'installing':
      return 'progress';
    case 'failed':
      return removal ? 'unremoved' : 'progress';
    case 'removing':
    case 'running':
    case 'kept':
      return state;
    default:
      return 'other';
  }
}

export function pollDelay({
  state,
  certificate,
}: Pick<AppShown, 'state' | 'certificate'>): number | null {
  if (state === 'installing' || state === 'removing') {
    return LIVE_POLL_MS;
  }
  return state === 'running' && certificate?.state === 'pending' ? CERTIFICATE_POLL_MS : null;
}

export function workRows(
  limits: readonly AppLimit[],
  members: readonly StackMember[] | null,
): WorkRow[] {
  const named = (members ?? []).flatMap((member) => (member.service ? [member.service] : []));
  const services =
    limits.length > 0 ? limits.map((limit) => limit.service) : Array.from(new Set(named));
  const ordered = services.sort((a, b) => Number(a !== MAIN_SERVICE) - Number(b !== MAIN_SERVICE));
  return ordered.map((service) => ({
    service,
    used:
      members === null ? null : memoryUsed(members.filter((member) => member.service === service)),
    limit: serviceLimit(limits, service),
  }));
}

export function concernsApp(data: unknown, id: string): boolean {
  return typeof data === 'object' && data !== null && (data as { id?: unknown }).id === id;
}

export async function answerTo<T>(
  client: KeelClient,
  func: string,
  params: object,
  options: CallOptions = {},
): Promise<Envelope<T>> {
  try {
    return await firstValueFrom(client.call<T>(func, params, options));
  } catch (error: unknown) {
    return { ok: false, error: unreachable(error) };
  }
}
