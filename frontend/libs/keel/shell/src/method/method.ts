import { isObject } from '@globalart/keel/forms';

export const METHOD_CREATE = 'auth.method.create';
export const METHOD_UPDATE = 'auth.method.update';
export const METHOD_GET = 'auth.method.get';
export const METHOD_NEW = 'auth.method.new';
export const METHOD_CHECK = 'auth.method.check';

export const METHOD_KIND_PREFIX = 'auth.method.kind.';
export const METHOD_ADD_KEY = 'keel.shell.method.add';
export const METHOD_SERVICES_KEY = 'keel.shell.method.services';
export const METHOD_REDIRECT_KEY = 'keel.shell.method.redirect';
export const METHOD_REDIRECT_HELP_KEY = 'keel.shell.method.redirect_help';
export const METHOD_CHECK_ACTION_KEY = 'keel.shell.method.check.action';
export const METHOD_CHECK_PREFIX = 'keel.shell.method.check.';
export const METHOD_GROUPS_PREFIX = 'keel.shell.method.groups.';

export const METHOD_KINDS: readonly string[] = [
  'google',
  'microsoft',
  'apple',
  'facebook',
  'github',
  'gitlab',
  'oidc',
];
export const DEFAULT_METHOD_KIND = 'oidc';
export const METHOD_SECRET_FIELDS: readonly string[] = ['secret', 'privateKey'];
export const METHOD_SILENT_VERDICT = 'unknown_silent';
export const METHOD_ALWAYS_UPDATED: readonly string[] = ['audience', 'factor'];

export interface FreshMethod {
  id: string;
  redirect: string;
}

export interface StoredMethod {
  id: string;
  kind: string;
  clientId?: string | null;
  redirect?: string | null;
}

export type ClientVerdict = 'accepted' | 'refused' | 'unknown';

export type GroupsVerdict = 'declared' | 'undeclared';

export interface CheckAnswer {
  client: ClientVerdict;
  groups: GroupsVerdict;
  answer?: string | null;
}

const CLIENT_VERDICTS: readonly unknown[] = ['accepted', 'refused', 'unknown'];
const GROUPS_VERDICTS: readonly unknown[] = ['declared', 'undeclared'];

export function isFreshMethod(value: unknown): value is FreshMethod {
  return (
    isObject(value) && typeof value['id'] === 'string' && typeof value['redirect'] === 'string'
  );
}

export function isStoredMethod(value: unknown): value is StoredMethod {
  return isObject(value) && typeof value['id'] === 'string' && typeof value['kind'] === 'string';
}

export function isCheckAnswer(value: unknown): value is CheckAnswer {
  return (
    isObject(value) &&
    CLIENT_VERDICTS.includes(value['client']) &&
    GROUPS_VERDICTS.includes(value['groups'])
  );
}

export function methodValuesOf(stored: StoredMethod): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(stored).filter(
      ([name, value]) => value !== null && !METHOD_SECRET_FIELDS.includes(name),
    ),
  );
}
