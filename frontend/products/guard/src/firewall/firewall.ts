import { KeelCallError, type CallOptions, type KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { NEVER, firstValueFrom, takeUntil, timeout, type Observable } from 'rxjs';

export const GUARD_FIREWALL = 'guard.firewall';
export const FIREWALL_GET = 'guard.firewall.get';
export const FIREWALL_ON = 'guard.firewall.on';
export const FIREWALL_OFF = 'guard.firewall.off';
export const FIREWALL_OFF_PREVIEW = 'guard.firewall.off_preview';
export const FIREWALL_KEEP = 'guard.firewall.keep';
export const FIREWALL_REVERT = 'guard.firewall.revert';
export const PORT_LIST = 'guard.port.list';
export const PORT_OPEN = 'guard.port.open';
export const PORT_EDIT = 'guard.port.edit';
export const PORT_CLOSE = 'guard.port.close';

export const LOCKS_OUT = 'guard.refused.locks_out';
export const NOT_ENTERED = 'guard.refused.not_entered';
export const BUSY = 'guard.refused.busy';
export const HOST_BUSY = 'host.error.busy';
export const NO_TRIAL = 'guard.refused.no_trial';
export const BUSIES: readonly string[] = [BUSY, HOST_BUSY];

export const TRIAL_SECONDS = 120;
export const POLL_MS = 2000;
export const AGAIN_MS = 1000;
export const ANSWER_MS = 5000;
export const CHANGE_MS = 30000;
export const ROWS_MAX = 1000;
export const KEEP_COMMAND = 'keel guard keep';

export const CANCEL_KEY = 'phx.cancel';

export const KEYS = {
  title: 'guard.firewall.title',
  off: 'guard.firewall.state.off',
  on: 'guard.firewall.state.on',
  blocked: 'guard.firewall.state.blocked',
  unmanaged: 'guard.firewall.state.unmanaged',
  notLoaded: 'guard.firewall.state.not_loaded',
  turnOn: 'guard.firewall.action.on',
  turnOff: 'guard.firewall.action.off',
  openPort: 'guard.firewall.action.open',
  recheck: 'guard.firewall.action.recheck',
  repeat: 'guard.firewall.action.repeat',
  dismiss: 'guard.firewall.action.dismiss',
  guests: 'guard.firewall.note.guests',
  containers: 'guard.firewall.note.containers',
  outside: 'guard.firewall.note.outside',
  ftpSilent: 'guard.firewall.note.ftp_silent',
  foreignTitle: 'guard.firewall.foreign.title',
  foreignText: 'guard.firewall.foreign.text',
  foreignHint: 'guard.firewall.foreign.hint',
  foreignFound: 'guard.firewall.foreign.found',
  foreignDetails: 'keel.shell.tasks.details',
  rolledBack: 'guard.firewall.rolled_back',
  rolledBackText: 'guard.firewall.rolled_back.text',
  unanswered: 'guard.firewall.unanswered',
  offTitle: 'guard.firewall.off.title',
  offText: 'guard.firewall.off.text',
  trialTitle: 'guard.firewall.trial.title',
  trialLeft: 'guard.firewall.trial.left',
  trialWaiting: 'guard.firewall.trial.waiting',
  trialEntered: 'guard.firewall.trial.entered',
  trialSshNone: 'guard.firewall.trial.ssh_none',
  trialSshSeen: 'guard.firewall.trial.ssh_seen',
  trialLost: 'guard.firewall.trial.lost',
  trialLostText: 'guard.firewall.trial.lost_text',
  trialLostKept: 'guard.firewall.trial.lost_kept',
  trialEnded: 'guard.firewall.trial.ended',
  trialKept: 'guard.firewall.trial.kept',
  trialOtherWay: 'guard.firewall.trial.other_way',
  trialCommand: 'guard.firewall.trial.command',
  trialChanges: 'guard.firewall.trial.changes',
  keep: 'guard.firewall.trial.keep',
  revert: 'guard.firewall.trial.revert',
  enableTitle: 'guard.firewall.enable.title',
  enableText: 'guard.firewall.enable.text',
  enableDatabase: 'guard.firewall.enable.database',
  enableTrial: 'guard.firewall.enable.trial',
  enableNodes: 'guard.firewall.enable.nodes',
  enableSubmit: 'guard.firewall.enable.submit',
  loseTitle: 'guard.firewall.lose.title',
  loseYours: 'guard.firewall.lose.yours',
  loseYoursSession: 'guard.firewall.lose.yours_session',
  loseSession: 'guard.firewall.lose.session',
  loseOther: 'guard.firewall.lose.other',
  loseAll: 'guard.firewall.lose.all',
  loseNodes: 'guard.firewall.lose.nodes',
  loseStays: 'guard.firewall.lose.panel_stays',
  loseSsh: 'guard.firewall.lose.confirm_ssh',
  loseConsole: 'guard.firewall.lose.confirm_console',
  agree: 'guard.firewall.lose.agree',
  anyway: 'guard.firewall.lose.anyway',
  anywayMany: 'guard.firewall.lose.anyway.many',
  edit: 'guard.port.action.edit',
  close: 'guard.port.action.close',
  overlaps: 'guard.port.overlaps',
  editTitle: 'guard.port.edit.title',
  editPorts: 'guard.port.edit.ports',
  editProgram: 'guard.port.edit.program',
  editAlways: 'guard.port.edit.always',
  closeTitle: 'guard.port.close.title',
  closeText: 'guard.port.close.text',
  openTitle: 'guard.port.open.title',
  openService: 'guard.port.open.service',
  openCustom: 'guard.port.open.custom',
  openProtocol: 'guard.port.open.protocol',
  openPorts: 'guard.port.open.ports',
  openPortsHint: 'guard.port.open.ports_hint',
  openSubmit: 'guard.port.open.submit',
  who: 'guard.port.reach.label',
  everyone: 'guard.port.open_to.everyone',
  addresses: 'guard.port.reach.addresses',
  server: 'guard.port.open_to.server',
  addressesHint: 'guard.port.reach.hint',
  mine: 'guard.port.reach.mine',
  note: 'guard.port.note',
  apply: 'phx.apply',
  applyTrial: 'guard.port.reach.trial',
  service: 'guard.service',
} as const;

export type FirewallState = 'off' | 'on' | 'trial' | 'not_loaded';
export type Choice = 'everyone' | 'addresses' | 'server';
export type Reach = Choice | 'container';
export type Party = 'panel' | 'ssh' | 'nodes';
export type Cause = 'expired' | 'rebooted' | 'reverted';
export type Way = 'direct' | 'proxied' | 'tunnel' | 'unknown';
export type Outcome = 'applied' | 'trial';

const CHOICES: readonly Choice[] = ['everyone', 'addresses', 'server'];

export interface Said {
  key: string;
  params: Record<string, unknown>;
}

export interface Foreign {
  found: string;
  place: string | null;
}

export interface Access {
  openTo: Reach;
  openText: string;
  addresses: string[];
  alwaysFrom: string[];
}

export interface Move {
  id: string;
  service: string | null;
  name: string;
  before: Access;
  after: Access;
}

export interface Trial {
  id: string;
  left: number;
  isEntered: boolean;
  sshSeen: string[];
  changes: Move[];
}

export interface RolledBack {
  id: string;
  why: Cause;
  canRepeat: boolean;
}

export interface Entry {
  way: Way;
  address: string | null;
  port: number | null;
  network: string | null;
}

export interface Ssh {
  isInstalled: boolean;
  ports: number[];
}

export interface Firewall {
  state: FirewallState;
  isOn: boolean;
  isManageable: boolean;
  obstacle: Said | null;
  conflicts: Foreign[];
  rules: number | null;
  trial: Trial | null;
  rolledBack: RolledBack | null;
  entry: Entry;
  ssh: Ssh;
  isFtpSilent: boolean;
  problems: Said[];
}

export interface Own {
  openTo: Choice;
  addresses: string[];
}

export interface Port extends Access {
  id: string;
  service: string | null;
  name: string;
  ports: string;
  program: string;
  own: Own | null;
  overlaps: string[];
  mark: string | null;
  markText: string | null;
  note: string;
  revision: string;
  isRule: boolean;
  isOffered: boolean;
  isAlwaysOpen: boolean;
  canEdit: boolean;
  canClose: boolean;
}

export interface PortPage {
  data: Port[];
}

export interface Loss {
  who: Party;
  address: string | null;
}

export interface Done {
  state: Outcome;
  id: string;
  left: number | null;
}

export interface Preview {
  banner?: string | null;
  items?: string[];
}

export interface Moment {
  steady: number;
  wall: number;
}

export interface Answered {
  envelope: Envelope;
  isAnswered: boolean;
  sent: Moment;
}

export interface Reading {
  firewall: Firewall;
  sent: Moment;
}

export interface Countdown {
  id: string;
  left: number;
  sent: Moment;
}

export function moment(): Moment {
  return { steady: performance.now(), wall: Date.now() };
}

export function remaining({ left, sent }: Countdown, now: Moment): number {
  const passed = Math.max(now.steady - sent.steady, now.wall - sent.wall);
  return Math.max(0, left - passed / 1000);
}

export function closest(held: Countdown | null, fresh: Countdown, now: Moment): Countdown {
  if (held === null || held.id !== fresh.id) {
    return fresh;
  }
  const left = remaining(held, now);
  return left <= fresh.left && left > remaining(fresh, now) ? held : fresh;
}

export function ask(
  client: KeelClient,
  func: string,
  params: unknown,
  options: CallOptions = {},
  limit = ANSWER_MS,
  until: Observable<unknown> = NEVER,
): Promise<Answered> {
  const sent = moment();
  const call = client.call(func, params, options).pipe(timeout(limit), takeUntil(until));
  return firstValueFrom(call).then(
    (envelope) => ({ envelope, isAnswered: true, sent }),
    (error: unknown) =>
      error instanceof KeelCallError
        ? { envelope: { ok: false, error: error.error }, isAnswered: true, sent }
        : { envelope: { ok: false, error: unreachable(error) }, isAnswered: false, sent },
  );
}

export function startedBy({ envelope, sent }: Answered): Countdown | null {
  const done = envelope.ok ? (envelope.data as Partial<Done> | null) : null;
  return done?.state === 'trial' && typeof done.id === 'string' && typeof done.left === 'number'
    ? { id: done.id, left: done.left, sent }
    : null;
}

export function firewallOf(envelope: Envelope): Firewall | CallError {
  if (!envelope.ok) {
    return envelope.error;
  }
  const data = envelope.data as Firewall | null;
  const isWhole =
    typeof data?.state === 'string' && Array.isArray(data.conflicts) && data.entry !== undefined;
  return isWhole ? data : unreachable(new TypeError(`${FIREWALL_GET} answered no state`));
}

export function portsOf(envelope: Envelope): Port[] | CallError {
  if (!envelope.ok) {
    return envelope.error;
  }
  const rows: unknown = (envelope.data as PortPage | null)?.data;
  return Array.isArray(rows)
    ? (rows as Port[])
    : unreachable(new TypeError(`${PORT_LIST} answered no ports`));
}

export function isError(value: unknown): value is CallError {
  return typeof value === 'object' && value !== null && 'key' in value && 'code' in value;
}

export function lossesOf(error: CallError): Loss[] {
  const losses = error.key === LOCKS_OUT ? error.params?.['losses'] : undefined;
  return Array.isArray(losses) ? losses.filter(isLoss) : [];
}

export function addressesOf(text: string): string[] {
  return text.split(/[\s,]+/).filter((part) => part !== '');
}

export function choicesOf(port: Port): readonly Choice[] {
  return port.isAlwaysOpen ? CHOICES.filter((choice) => choice !== 'server') : CHOICES;
}

export function choiceOf(port: Port): Choice {
  return port.own?.openTo ?? (port.isAlwaysOpen ? 'everyone' : 'server');
}

export function narrows(port: Port, to: Choice, addresses: readonly string[]): boolean {
  if (port.openTo === 'server' || to === 'everyone') {
    return false;
  }
  const own = port.own;
  return !(to === 'addresses' && own?.openTo === 'addresses' && covers(addresses, own.addresses));
}

export function canConfirm(entry: Entry): boolean {
  return entry.way === 'direct' || entry.way === 'proxied';
}

export function clock(seconds: number): string {
  const whole = Math.max(0, Math.ceil(seconds));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

export function pause(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

function covers(all: readonly string[], some: readonly string[]): boolean {
  return some.every((one) => all.includes(one));
}

function isLoss(value: unknown): value is Loss {
  if (typeof value !== 'object' || value === null) {
    return false;
  }
  const who: unknown = Reflect.get(value, 'who');
  const address: unknown = Reflect.get(value, 'address');
  return (
    (who === 'panel' || who === 'ssh' || who === 'nodes') &&
    (address === null || typeof address === 'string')
  );
}
