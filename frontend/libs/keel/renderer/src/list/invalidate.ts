import type { Descriptor, Event as KeelEvent } from '@globalart/keel/meta';
import { auditTime, filter, type Observable } from 'rxjs';

export const MASK_SUFFIX = '.*';
export const INVALIDATE_DEBOUNCE_MS = 250;

export function maskMatches(mask: string, name: string): boolean {
  if (!mask.endsWith(MASK_SUFFIX)) {
    return mask === name;
  }
  const prefix = mask.slice(0, -MASK_SUFFIX.length);
  return name.startsWith(`${prefix}.`) && name.length > prefix.length + 1;
}

export function matchesAny(masks: readonly string[], name: string): boolean {
  return masks.some((mask) => maskMatches(mask, name));
}

export function concerns(descriptor: Descriptor, func: string): boolean {
  const ui = descriptor.ui;
  return (
    matchesAny(ui?.invalidate_on ?? [], func) ||
    (ui?.actions ?? []).some((action) => action.function === func || action.screen === func)
  );
}

export function invalidations(
  events: Observable<KeelEvent>,
  masks: () => readonly string[],
  withinMs = INVALIDATE_DEBOUNCE_MS,
): Observable<KeelEvent> {
  return events.pipe(
    filter((event) => matchesAny(masks(), event.type)),
    auditTime(withinMs),
  );
}
