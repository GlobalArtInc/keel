import type {
  IdentityOverview,
  KeelDates,
  KeelI18n,
  OwnMethod,
  OwnPasskey,
} from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { DAY_FORMAT } from '@globalart/keel/renderer';

export const SECURITY_WAYS_KEY = 'keel.shell.security.ways';
export const SECURITY_CHANGED_KEY = 'keel.shell.security.changed';
export const SECURITY_CHANGE_KEY = 'keel.shell.security.change';
export const SECURITY_MANAGED_KEY = 'keel.shell.security.managed';
export const SECURITY_PASSKEYS_KEY = 'keel.shell.security.passkeys';
export const SECURITY_PASSKEY_NAME_KEY = 'keel.shell.security.passkey_name';
export const SECURITY_PASSKEY_ADDED_KEY = 'keel.shell.security.passkey_added';
export const SECURITY_PASSKEY_ELSEWHERE_KEY = 'keel.shell.security.passkey_elsewhere';
export const SECURITY_ADD_KEY = 'keel.shell.security.add';
export const SECURITY_ADD_ANOTHER_KEY = 'keel.shell.security.add_another';
export const SECURITY_REMOVE_KEY = 'keel.shell.security.remove';
export const SECURITY_REVOKE_NOTE_KEY = 'keel.shell.security.revoke_note';
export const SECURITY_LINKED_KEY = 'keel.shell.security.linked';
export const SECURITY_LINKED_LABEL_KEY = 'keel.shell.security.linked_label';
export const SECURITY_NOT_LINKED_KEY = 'keel.shell.security.not_linked';
export const SECURITY_LINK_KEY = 'keel.shell.security.link';
export const SECURITY_UNLINK_KEY = 'keel.shell.security.unlink';
export const SECURITY_LINK_DONE_KEY = 'keel.shell.security.link_done';
export const SECURITY_LINK_DONE_AS_KEY = 'keel.shell.security.link_done_as';
export const PASSKEY_EXISTS_KEY = 'auth.error.passkey_exists';
export const PASSKEY_UNSUPPORTED_KEY = 'auth.error.passkey_unsupported';
export const OWN_SESSION_KEY = 'auth.error.own_session';

const DEVICES: readonly DeviceName[] = [
  { sign: /iPhone/, name: 'iPhone' },
  { sign: /Macintosh/, name: 'MacBook' },
  { sign: /Windows NT/, name: 'Windows PC' },
];
const ANY_DEVICE = 'Passkey';

interface DeviceName {
  sign: RegExp;
  name: string;
}

export type OverviewState =
  | { phase: 'loading' }
  | { phase: 'ready'; overview: IdentityOverview }
  | { phase: 'failed'; error: CallError };

export type WayAction = 'link' | 'unlink' | null;

export interface PasskeyLine {
  passkey: OwnPasskey;
  added: string;
  text: string;
  removeLabel: string;
}

export interface ServiceLine {
  method: OwnMethod;
  note: string;
  action: WayAction;
}

export async function answered<T>(pending: Promise<Envelope<T>>): Promise<Envelope<T>> {
  try {
    return await pending;
  } catch (error: unknown) {
    return { ok: false, error: unreachable(error) };
  }
}

export function deviceName(agent: string): string {
  return DEVICES.find((device) => device.sign.test(agent))?.name ?? ANY_DEVICE;
}

export function changeable(overview: IdentityOverview): boolean {
  return overview.editable && overview.password.set;
}

export function passwordNote(
  overview: IdentityOverview,
  i18n: KeelI18n,
  dates: KeelDates,
): string | null {
  const { set, changedAt } = overview.password;
  if (!set) {
    return i18n.t(SECURITY_MANAGED_KEY);
  }
  return changedAt
    ? i18n.t(SECURITY_CHANGED_KEY, { date: dates.format(changedAt, DAY_FORMAT) })
    : null;
}

export function passkeyLines(
  overview: IdentityOverview,
  i18n: KeelI18n,
  dates: KeelDates,
): PasskeyLine[] {
  return overview.passkeys.items.map((passkey) => {
    const added = i18n.t(SECURITY_PASSKEY_ADDED_KEY, {
      name: passkey.name,
      date: dates.format(passkey.createdAt, DAY_FORMAT),
    });
    return {
      passkey,
      added,
      text: passkey.usable ? added : `${passkey.name}, ${i18n.t(SECURITY_PASSKEY_ELSEWHERE_KEY)}`,
      removeLabel: `${i18n.t(SECURITY_REMOVE_KEY)} ${added}`,
    };
  });
}

export function serviceLines(
  overview: IdentityOverview,
  i18n: KeelI18n,
  dates: KeelDates,
): ServiceLine[] {
  const open = changeable(overview);
  return overview.methods
    .filter((method) => method.enabled || method.identity)
    .map((method) => ({
      method,
      note: linkNote(method, i18n, dates),
      action: open ? (method.identity ? 'unlink' : 'link') : null,
    }));
}

export function trustedNames(overview: IdentityOverview): string[] {
  return overview.methods
    .filter((method) => method.identity && method.trusted)
    .map((method) => method.name);
}

function linkNote(method: OwnMethod, i18n: KeelI18n, dates: KeelDates): string {
  if (!method.identity) {
    return i18n.t(SECURITY_NOT_LINKED_KEY);
  }
  const { label, createdAt } = method.identity;
  const date = dates.format(createdAt, DAY_FORMAT);
  return label
    ? i18n.t(SECURITY_LINKED_LABEL_KEY, { label, date })
    : i18n.t(SECURITY_LINKED_KEY, { date });
}
