import { KeelCallError, type KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';

export const EVENT_MASKS: readonly string[] = ['kube.workload.*', 'kube.cluster.*'];

export function callErrorOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}

export function envelopeOf<T>(
  client: KeelClient,
  func: string,
  params: unknown,
): Promise<Envelope<T>> {
  return firstValueFrom(client.call<T>(func, params)).catch((error: unknown): Envelope<T> => ({
    ok: false,
    error: callErrorOf(error),
  }));
}
