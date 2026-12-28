import { KeelCallError } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError } from '@globalart/keel/meta';

export const CONTAINER_GET = 'containers.container.get';
export const CONTAINER_LIST = 'containers.container.list';
export const CONTAINER_LOGS = 'containers.container.logs';
export const CONTAINER_TERMINAL = 'containers.container.terminal';
export const PUBLICATION_LIST = 'containers.publication.list';
export const PUBLICATION_PAGE = 200;
export const PORT_LIST = 'containers.container.port.list';
export const PORT_ADD = 'add';
export const PORT_CHANGES: readonly string[] = ['edit', 'open', 'close'];
export const PORT_REMOVAL: readonly string[] = ['remove'];
export const FILE_LIST = 'containers.container.file.list';
export const FILE_ADD = 'add';
export const FILE_ACTIONS: readonly string[] = ['edit', 'remove'];

export const PUBLICATION_ACTIONS = [
  { id: 'publish', allowed: 'canPublish' },
  { id: 'edit', allowed: 'canEdit' },
  { id: 'unpublish', allowed: 'canUnpublish' },
] as const;

export const ACTION_IDS = ['restart', 'start', 'stop', 'update', 'revert', 'remove'] as const;
export const REMOVE_ACTION = 'remove';

export const EVENT_MASKS: readonly string[] = ['containers.container.*'];
export const PUBLICATION_MASKS: readonly string[] = [
  'containers.publication.*',
  'hosting.site.*',
  'hosting.certificate.*',
];

const VIEW = 'containers.container.view';

export const KEYS = {
  title: `${VIEW}.title`,
  tabOverview: `${VIEW}.tab.overview`,
  tabLogs: `${VIEW}.tab.logs`,
  tabTerminal: `${VIEW}.tab.terminal`,
  terminalShell: `${VIEW}.terminal.shell`,
  terminalAuto: `${VIEW}.terminal.auto`,
  terminalOpen: `${VIEW}.terminal.open`,
  terminalIdle: `${VIEW}.terminal.idle`,
  terminalAudit: `${VIEW}.terminal.audit`,
  terminalOpenedBy: `${VIEW}.terminal.openedBy`,
  terminalEnd: `${VIEW}.terminal.end`,
  logGone: `${VIEW}.log.gone`,
  stack: `${VIEW}.stack`,
  stale: `${VIEW}.stale`,
  staleUnknown: `${VIEW}.staleUnknown`,
  unreloaded: `${VIEW}.unreloaded`,
  removed: 'containers.failed.no_container',
  limits: `${VIEW}.limits.title`,
  memory: `${VIEW}.limits.memory`,
  cpu: `${VIEW}.limits.cpu`,
  of: `${VIEW}.limits.of`,
  cores: `${VIEW}.limits.cores`,
  coresUsed: `${VIEW}.limits.coresUsed`,
  afterFailure: `${VIEW}.limits.afterFailure`,
  withServer: `${VIEW}.limits.withServer`,
  restarts: `${VIEW}.limits.restarts`,
  starts: `${VIEW}.limits.starts`,
  stays: `${VIEW}.limits.stays`,
  address: `${VIEW}.address.title`,
  addressColumn: `${VIEW}.address.address`,
  inside: `${VIEW}.address.inside`,
  openTo: `${VIEW}.address.open`,
  reachPanel: `${VIEW}.address.panel`,
  addressActions: `${VIEW}.address.actions`,
  certificateUntil: `${VIEW}.address.certificateUntil`,
  certificatePending: `${VIEW}.address.certificatePending`,
  certificateNone: `${VIEW}.address.certificateNone`,
  certificateFailed: `${VIEW}.address.certificateFailed`,
  publicationsUnread: `${VIEW}.address.unread`,
  noPorts: `${VIEW}.address.none`,
  image: `${VIEW}.image.title`,
  imageName: `${VIEW}.image.name`,
  tag: `${VIEW}.image.tag`,
  digest: `${VIEW}.image.digest`,
  registry: `${VIEW}.image.registry`,
  newer: `${VIEW}.image.newer`,
  previous: `${VIEW}.image.previous`,
  health: `${VIEW}.health.title`,
  result: `${VIEW}.health.result`,
  checks: `${VIEW}.health.checks`,
  often: `${VIEW}.health.often`,
  every: `${VIEW}.health.every`,
  unhealthyAfter: `${VIEW}.health.unhealthyAfter`,
  failures: `${VIEW}.health.failures`,
  volumes: `${VIEW}.volumes.title`,
  volume: `${VIEW}.volumes.volume`,
  folder: `${VIEW}.volumes.folder`,
  size: `${VIEW}.volumes.size`,
  readOnly: `${VIEW}.volumes.readOnly`,
  variables: `${VIEW}.variables.title`,
  variableName: `${VIEW}.variables.name`,
  variableValue: `${VIEW}.variables.value`,
  secrets: `${VIEW}.secrets.title`,
  secretName: `${VIEW}.secrets.name`,
  secretValue: `${VIEW}.secrets.value`,
  hidden: `${VIEW}.secrets.hidden`,
  files: `${VIEW}.files.title`,
  noFiles: `${VIEW}.files.none`,
  fileActions: `${VIEW}.files.actions`,
  filesInStack: `${VIEW}.files.in_stack`,
} as const;

export type ContainerStatus =
  'created' | 'running' | 'restarting' | 'paused' | 'stopped' | 'failed' | 'violates' | 'unknown';

export type Tone = 'success' | 'warning' | 'danger' | 'muted';

export const STATUS_TONES: Readonly<Record<ContainerStatus, Tone>> = {
  created: 'muted',
  running: 'success',
  restarting: 'danger',
  paused: 'warning',
  stopped: 'muted',
  failed: 'danger',
  violates: 'warning',
  unknown: 'warning',
};

export const HEALTH_TONES: Readonly<Record<string, Tone>> = {
  healthy: 'success',
  unhealthy: 'danger',
  starting: 'warning',
};

export interface PortView {
  address: string;
  serverPort: number;
  containerPort: string;
  reach: 'internet' | 'panel' | 'server' | null;
  forWebsites: boolean;
}

export interface PublicationRow {
  id: string;
  container: string;
  containerName: string;
  port: string;
  address: string | null;
  forWebsites: boolean;
  publication: string | null;
  domain: string | null;
  url: string | null;
  state: 'active' | 'waiting' | 'error' | null;
  note: string | null;
  certificate: 'none' | 'pending' | 'issued' | 'failed' | null;
  certificateUntil: string | null;
  canPublish: boolean;
  canEdit: boolean;
  canUnpublish: boolean;
}

export interface PortRow {
  id: string;
  container: string;
  address: string;
  serverPort: number;
  port: string;
  canChange: boolean;
  canRemove: boolean;
  canOpen: boolean;
  canClose: boolean;
}

export interface FileRow {
  id: string;
  container: string;
  name: string;
  target: string;
  size: number | null;
  secret: boolean;
  canChange: boolean;
}

export interface HealthView {
  result: string | null;
  command: string | null;
  intervalSeconds: number | null;
  retries: number | null;
}

export interface VolumeView {
  kind: 'volume' | 'folder';
  name: string;
  path: string;
  readOnly: boolean;
  size: number | null;
}

export interface TerminalOffer {
  allowed: boolean;
  reason: string | null;
}

export interface ContainerPage {
  id: string;
  engineId: string | null;
  isRunning: boolean;
  name: string;
  status: ContainerStatus;
  kind: 'own' | 'foreign' | 'violator';
  server: string;
  project: string | null;
  note: string | null;
  isStale: boolean;
  seenAt: string | null;
  reason: string | null;
  canStart: boolean;
  canStop: boolean;
  canRestart: boolean;
  canRemove: boolean;
  canUpdate: boolean;
  canRevert: boolean;
  canChangePorts: boolean;
  canChangeFiles: boolean;
  terminal?: TerminalOffer | null;
  image: {
    name: string;
    tag: string | null;
    digest: string | null;
    updateTag: string | null;
    previous: string | null;
  };
  cpu: number | null;
  cpuLimit: number | null;
  memoryUsed: number | null;
  memoryLimit: number | null;
  restartsAfterFailure: boolean | null;
  startsWithServer: boolean | null;
  ports: PortView[];
  health: HealthView | null;
  volumes: VolumeView[];
  variables: { name: string; value: string }[];
  secrets: { name: string; path: string | null }[];
}

const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
const STEP = 1024;
const DIGEST_HEAD = 15;
const DIGEST_TAIL = 4;

export function bytes(value: number, locale: string): string {
  let size = value;
  let unit = 0;
  while (size >= STEP && unit < UNITS.length - 1) {
    size /= STEP;
    unit += 1;
  }
  const digits = size < 10 && unit > 0 ? 1 : 0;
  const shown = new Intl.NumberFormat(locale, { maximumFractionDigits: digits }).format(size);
  return `${shown} ${UNITS[unit]}`;
}

export function amount(value: number, locale: string): string {
  return new Intl.NumberFormat(locale, { maximumFractionDigits: 2 }).format(value);
}

export function shortDigest(digest: string): string {
  return digest.length > DIGEST_HEAD + DIGEST_TAIL
    ? `${digest.slice(0, DIGEST_HEAD)}…${digest.slice(-DIGEST_TAIL)}`
    : digest;
}

export function share(used: number, limit: number): number {
  return limit > 0 ? Math.min(100, Math.max(0, (used / limit) * 100)) : 0;
}

export function callErrorOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}
