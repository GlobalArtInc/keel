import type { KeelI18n } from '@globalart/keel/client';
import type { Descriptor, UiAttrs } from '@globalart/keel/meta';
import type { PhxToastService } from '@globalart/phoenix-ui';
import { defsOf, isObject, propertiesOf, resolveSchema, type JsonObject } from './schema';

export const NOTICE_MORE_KEY = 'keel.notice.more';
export const NOTICE_LINES = 5;

export function noticeOf(descriptor: Descriptor, data: unknown): string[] {
  const result = isObject(descriptor.result) ? descriptor.result : {};
  const lines: string[] = [];
  collect(result, defsOf(result), data, lines);
  return lines;
}

export function tellNotice(
  toasts: PhxToastService,
  i18n: KeelI18n,
  lines: readonly string[],
): void {
  if (lines.length === 0) {
    return;
  }
  const shown = lines.slice(0, NOTICE_LINES).map((line) => line.replace(/[\r\n]+/g, ' '));
  if (lines.length > NOTICE_LINES) {
    shown.push(i18n.t(NOTICE_MORE_KEY, { count: lines.length - NOTICE_LINES }));
  }
  toasts.warning(shown.join('\n'), { timeout: 0, closable: true });
}

function collect(schema: JsonObject, defs: JsonObject, data: unknown, lines: string[]): void {
  if (!isObject(data)) {
    return;
  }
  for (const [name, property] of Object.entries(propertiesOf(schema))) {
    const resolved = resolveSchema(property, defs);
    const attrs = resolved.schema['x-ui'];
    const value = data[name];
    if (isObject(attrs) && (attrs as UiAttrs).notice === true) {
      if (Array.isArray(value)) {
        lines.push(...value.filter((line): line is string => typeof line === 'string'));
      }
    } else if (resolved.type === 'object') {
      collect(resolved.schema, defs, value, lines);
    }
  }
}
