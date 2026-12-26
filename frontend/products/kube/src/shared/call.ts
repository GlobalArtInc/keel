import { KeelCallError } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';

export const EVENT_MASKS: readonly string[] = ['kube.workload.*', 'kube.cluster.*'];

export function callErrorOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}
