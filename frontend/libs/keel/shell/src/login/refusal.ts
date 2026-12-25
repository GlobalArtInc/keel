import type { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';

export function refusal(i18n: KeelI18n, error: CallError): string {
  const field = error.fields?.find((entry) => typeof entry.key === 'string');
  return typeof field?.key === 'string'
    ? i18n.t(field.key, field.params)
    : i18n.t(error.key, error.params);
}
