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
export const POD_TERMINAL = 'kube.pod.terminal';
export const TERMINAL_OFF_REASON = 'kube.object.refusal.terminal_off.text';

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
  allEvents: `${VIEW}.allEvents`,
  allEventsLabel: `${VIEW}.allEventsLabel`,
  containers: `${VIEW}.containers`,
  ports: `${VIEW}.ports`,
  forward: `${VIEW}.forward.title`,
  forwardNote: `${VIEW}.forward.note`,
  forwardPodNote: `${VIEW}.forward.podNote`,
  keys: `${VIEW}.keys`,
  kindIn: `${VIEW}.kindIn`,
  rules: `${VIEW}.rules`,
  tls: `${VIEW}.tls`,
  conditions: `${VIEW}.conditions`,
  labels: `${VIEW}.labels`,
  empty: `${VIEW}.empty`,
  name: `${VIEW}.column.name`,
  port: `${VIEW}.column.port`,
  podPort: `${VIEW}.column.podPort`,
  protocol: `${VIEW}.column.protocol`,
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
  memoryLimit: `${VIEW}.container.memoryLimit`,
  lastEndTitle: `${VIEW}.container.lastEndTitle`,
  asks: `${VIEW}.container.asks`,
  cpu: `${VIEW}.container.cpu`,
  age: `${VIEW}.column.age`,
  readyOf: `${VIEW}.readyOf`,
  noReadyPods: `${VIEW}.noReadyPods`,
  restartOnce: `${VIEW}.restarts.one`,
  restarts: `${VIEW}.restarts.many`,
  lastEnd: `${VIEW}.container.lastEnd`,
  code: `${VIEW}.container.code`,
  ready: `${VIEW}.ready`,
  notReady: `${VIEW}.notReady`,
  updateRights: `${VIEW}.updateRights`,
  editCluster: `${VIEW}.editCluster`,
  stale: `${VIEW}.stale`,
  readOnly: `${VIEW}.readOnly`,
  silent: `${VIEW}.silent`,
  nodeEventsLeftOut: `${VIEW}.leftOut.nodeEvents`,
  eventsLeftOut: `${VIEW}.leftOut.events`,
} as const;

const TERMINAL_VIEW = `${VIEW}.terminal`;

const TERMINAL_END = `${TERMINAL_VIEW}.end`;

export const TERMINAL_LOST_KEY = `${TERMINAL_END}.lost`;

export const TERMINAL_END_KEYS: ReadonlyMap<string, string> = new Map([
  ['draining', `${TERMINAL_END}.draining`],
  ['expired', `${TERMINAL_END}.expired`],
  ['limit', `${TERMINAL_END}.limit`],
]);

export const TERMINAL_KEYS = {
  tab: `${TERMINAL_VIEW}.tab`,
  container: `${TERMINAL_VIEW}.container`,
  shell: `${TERMINAL_VIEW}.shell`,
  auto: `${TERMINAL_VIEW}.auto`,
  open: `${TERMINAL_VIEW}.open`,
  idle: `${TERMINAL_VIEW}.idle`,
  audit: `${TERMINAL_VIEW}.audit`,
  openedBy: `${TERMINAL_VIEW}.openedBy`,
} as const;

export const PODS_READY_FACT = 'kube.object.fact.pods_ready';

export type Part = 'status' | 'managed' | 'owner' | 'pods' | 'events';

export interface Opening {
  screen: string;
  params: Record<string, string>;
}

export interface Refusal {
  reason:
    | 'outdated'
    | 'foreign'
    | 'outside'
    | 'left_out'
    | 'nothing_read'
    | 'secrets_off'
    | 'absent'
    | 'silent'
    | 'create_view_only'
    | 'create_full'
    | 'create_unknown'
    | 'create_own'
    | 'create_secret';
  title: string;
  text: string;
}

export type Shade = Tone | 'info' | 'neutral';

export interface ObjectStatus {
  key: string;
  tone: Shade;
  text: string | null;
  code: string | null;
  word: string;
  count: number | null;
}

export interface Readiness {
  ready: number;
  total: number;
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

export interface ContainerEnd {
  reason: string | null;
  word: string;
  code: number;
  at: string | null;
}

export interface ContainerPort {
  name: string | null;
  port: number;
  protocol: string;
}

export interface ObjectContainer {
  name: string;
  image: string;
  ready: boolean;
  restarts: number;
  status: 'waiting' | 'running' | 'ended';
  reason: string | null;
  state: { word: string; tone: Shade };
  lastEnd: ContainerEnd | null;
  init: boolean;
  cpuRequest: number | null;
  memoryRequest: number | null;
  memoryLimit: number | null;
  ports: ContainerPort[];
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
  namespace: string;
  ready: boolean;
  node: string | null;
  object: string | null;
  createdAt: string | null;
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
  phase: string | null;
  restarts: number | null;
  readiness: Readiness | null;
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
  eventsTotal: number;
  denied: Part[];
  unread: Part[];
  leftOut: Part[];
  actions: { yaml: Offer; edit: Offer; delete: Offer; logs: Offer; terminal?: Offer };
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

const OWN_LIST_KINDS: readonly string[] = [
  'node',
  'namespace',
  'event',
  'pod',
  'deployment',
  'stateful_set',
  'daemon_set',
  'replica_set',
  'replication_controller',
  'job',
  'cron_job',
  'config_map',
  'secret',
  'autoscaler',
  'vertical_autoscaler',
  'quota',
  'limit_range',
  'disruption_budget',
  'priority_class',
  'runtime_class',
  'lease',
  'mutating_webhook',
  'validating_webhook',
  'scaled_object',
  'scaled_job',
  'service',
  'endpoint',
  'endpoints',
  'ingress',
  'ingress_class',
  'network_policy',
  'gateway_class',
  'gateway',
  'http_route',
  'grpc_route',
  'tls_route',
  'tcp_route',
  'udp_route',
  'listener_set',
  'backend_tls_policy',
  'reference_grant',
  'volume_claim',
  'volume',
  'storage_class',
  'resource_claim',
  'resource_claim_template',
  'device_class',
  'resource_slice',
  'kustomization',
  'helm_release',
  'service_account',
  'role',
  'cluster_role',
  'role_binding',
  'cluster_role_binding',
];

const SHARED_LIST_KINDS: Readonly<Record<string, readonly string[]>> = {
  admission_policy: [
    'validating_admission_policy',
    'validating_admission_policy_binding',
    'mutating_admission_policy',
    'mutating_admission_policy_binding',
  ],
  trigger_authentication: ['trigger_authentication', 'cluster_trigger_authentication'],
  flux_source: ['git_repository', 'oci_repository', 'helm_repository', 'helm_chart', 'bucket'],
  image_automation: ['image_repository', 'image_policy', 'image_update_automation'],
  notification: ['alert', 'provider', 'receiver'],
};

export const KIND_LISTS: ReadonlyMap<string, string> = new Map([
  ...OWN_LIST_KINDS.map((kind) => [kind, `kube.${kind}.list`] as const),
  ...Object.entries(SHARED_LIST_KINDS).flatMap(([section, kinds]) =>
    kinds.map((kind) => [kind, `kube.${section}.list`] as const),
  ),
]);

export function listOf(address: string): string | null {
  return KIND_LISTS.get(address.split('/')[1] ?? '') ?? null;
}

export function elsewhere({ id, cluster }: ObjectPick): Opening | null {
  const list = listOf(id);
  return cluster && cluster !== id.split('/')[0] && list !== null
    ? { screen: list, params: { cluster } }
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
