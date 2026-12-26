import type { Action } from '@globalart/keel/meta';
import type { LogSource, Tone } from '../workload/workload';
import type { YamlTarget } from '../workload/yaml';

export const OBJECT_GET = 'kube.object.get';
export const OBJECT_YAML = 'kube.object.yaml';
export const OBJECT_YAML_CHECK = 'kube.object.yaml.check';
export const OBJECT_YAML_APPLY = 'kube.object.yaml.apply';
export const OBJECT_DELETE = 'kube.object.delete';
export const OBJECT_DELETE_PREVIEW = 'kube.object.delete.preview';
export const POD_LOG = 'kube.pod.log';

export const DELETE_ACTION: Action = {
  id: 'delete',
  role: 'delete',
  function: OBJECT_DELETE,
  confirm: { from: OBJECT_DELETE_PREVIEW, destructive: true },
};

export const KIND_REASON = 'kube.object.action.kind';
export const OBJECT_MASKS: readonly string[] = [
  'kube.object.*',
  'kube.workload.*',
  'kube.cluster.*',
];

const VIEW = 'kube.object.view';

export const OBJECT_KEYS = {
  title: `${VIEW}.title`,
  days: `${VIEW}.age.days`,
  hours: `${VIEW}.age.hours`,
  minutes: `${VIEW}.age.minutes`,
  about: `${VIEW}.about`,
  containers: `${VIEW}.containers`,
  ports: `${VIEW}.ports`,
  keys: `${VIEW}.keys`,
  rules: `${VIEW}.rules`,
  tls: `${VIEW}.tls`,
  conditions: `${VIEW}.conditions`,
  labels: `${VIEW}.labels`,
  empty: `${VIEW}.empty`,
  port: `${VIEW}.column.port`,
  target: `${VIEW}.column.target`,
  nodePort: `${VIEW}.column.nodePort`,
  key: `${VIEW}.column.key`,
  size: `${VIEW}.column.size`,
  host: `${VIEW}.column.host`,
  path: `${VIEW}.column.path`,
  service: `${VIEW}.column.service`,
  hosts: `${VIEW}.column.hosts`,
  secret: `${VIEW}.column.secret`,
  condition: `${VIEW}.column.condition`,
  value: `${VIEW}.column.value`,
  why: `${VIEW}.column.why`,
  changed: `${VIEW}.column.changed`,
  anyHost: `${VIEW}.anyHost`,
  binary: `${VIEW}.binary`,
  init: `${VIEW}.init`,
  running: `${VIEW}.container.running`,
  waiting: `${VIEW}.container.waiting`,
  ended: `${VIEW}.container.ended`,
  lastEnd: `${VIEW}.container.lastEnd`,
  code: `${VIEW}.container.code`,
  ready: `${VIEW}.ready`,
  notReady: `${VIEW}.notReady`,
  updateRights: `${VIEW}.updateRights`,
  editCluster: `${VIEW}.editCluster`,
  stale: `${VIEW}.stale`,
  readOnly: `${VIEW}.readOnly`,
  silent: `${VIEW}.silent`,
} as const;

export type Part = 'status' | 'managed' | 'owner' | 'pods' | 'events';

export interface Opening {
  screen: string;
  params: Record<string, string>;
}

export interface Refusal {
  reason: 'outdated' | 'foreign' | 'outside' | 'secrets_off' | 'absent' | 'silent';
  title: string;
  text: string;
  command: string | null;
}

export interface ObjectStatus {
  key: string;
  tone: Tone | 'info' | 'neutral';
  text: string | null;
}

export interface Managed {
  by: string;
  name: string;
  namespace: string | null;
}

export interface Owner {
  kind: string;
  name: string;
  open: Opening | null;
}

export interface Fact {
  key: string;
  value: string;
  mono: boolean;
  open: Opening | null;
}

export interface ObjectContainer {
  name: string;
  image: string;
  ready: boolean;
  restarts: number;
  status: 'waiting' | 'running' | 'ended';
  reason: string | null;
  lastEnd: { reason: string | null; code: number; at: string | null } | null;
  init: boolean;
}

export interface Port {
  name: string | null;
  port: number;
  target: string | null;
  protocol: string;
  node: number | null;
}

export interface ServicePod {
  name: string;
  ready: boolean;
  node: string | null;
  object: string | null;
}

export interface DataKey {
  name: string;
  bytes: number;
  binary: boolean;
}

export interface Rule {
  host: string | null;
  path: string;
  service: string;
  port: string | null;
  open: Opening | null;
}

export interface Tls {
  hosts: string[];
  secret: string | null;
}

export interface Condition {
  type: string;
  status: string;
  reason: string | null;
  message: string | null;
  changedAt: string | null;
}

export interface Label {
  name: string;
  value: string;
}

export interface ObjectEvent {
  type: 'Warning' | 'Normal';
  reason: string;
  message: string;
  count: number;
  lastAt: string | null;
}

export interface Offer {
  allowed: boolean;
  reason: string | null;
}

export interface ObjectPage {
  id: string;
  object: string;
  cluster: { id: string; name: string };
  kind: string;
  name: string;
  namespace: string | null;
  createdAt: string | null;
  refusal: Refusal | null;
  status: ObjectStatus | null;
  managed: Managed | null;
  owner: Owner | null;
  facts: Fact[];
  containers: ObjectContainer[];
  ports: Port[];
  pods: ServicePod[];
  keys: DataKey[];
  rules: Rule[];
  tls: Tls[];
  conditions: Condition[];
  labels: Label[];
  events: ObjectEvent[];
  denied: Part[];
  unread: Part[];
  actions: { yaml: Offer; edit: Offer; delete: Offer; logs: Offer };
}

export interface Deleted {
  deleted: number;
  results: {
    id: string;
    outcome: 'deleted' | 'gone' | 'replaced' | 'managed' | 'refused' | 'unsent' | 'lost';
    reason: string | null;
  }[];
  notices: string[];
}

const LISTED_KINDS: readonly string[] = ['pod', 'config_map', 'service', 'ingress'];

export function listOf(address: string): string {
  return `kube.${address.split('/')[1]}.list`;
}

export function elsewhere({ id, cluster }: ObjectPick): Opening | null {
  const [held, kind = ''] = id.split('/');
  return cluster && cluster !== held && LISTED_KINDS.includes(kind)
    ? { screen: listOf(id), params: { cluster } }
    : null;
}

export interface ObjectPick {
  id: string;
  cluster?: string;
}

export function objectPick(params: Record<string, unknown>): ObjectPick {
  const id = String(params['id'] ?? '');
  const cluster = params['cluster'];
  return typeof cluster === 'string' ? { id, cluster } : { id };
}

export function objectYaml(pick: ObjectPick): YamlTarget {
  return {
    get: OBJECT_YAML,
    check: OBJECT_YAML_CHECK,
    apply: OBJECT_YAML_APPLY,
    read: { ...pick },
    write: { id: pick.id },
    errors: { managed: 'kube.object.error.managed', changed: 'kube.object.error.yaml_changed' },
  };
}

export function podLog(id: string): LogSource {
  return {
    func: POD_LOG,
    id,
    params: ({ container, previous }, since) =>
      since === null ? { id, container, previous } : { id, container, previous, since },
  };
}
