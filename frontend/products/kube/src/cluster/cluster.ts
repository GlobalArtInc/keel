import type { NamespacesShown } from '../shared/showing';

export const CLUSTER_OVERVIEW = 'kube.cluster.overview';
export const CLUSTER_LOAD = 'kube.cluster.load';
export const CLUSTER_LIST = 'kube.cluster.list';
export const CLUSTER_EDIT = 'kube.cluster.edit';
export const CLUSTER_RECHECK = 'kube.cluster.recheck';
export const CLUSTER_DELETE = 'kube.cluster.delete';
export const CLUSTER_ACCESS = 'kube.cluster.access';
export const NODE_LIST = 'kube.node.list';
export const EVENT_LIST = 'kube.event.list';

export const NODES_SHOWN = 10;
export const HOT_SHARE = 0.85;

const VIEW = 'kube.overview';

export const KEYS = {
  title: `${VIEW}.title`,
  edit: `${VIEW}.edit`,
  recheck: `${VIEW}.recheck`,
  more: `${VIEW}.more`,
  problemsCount: `${VIEW}.problemsCount`,
  problemsOne: `${VIEW}.problemsOne`,
  notAnswering: `${VIEW}.notAnswering`,
  neverSeen: `${VIEW}.neverSeen`,
  problems: `${VIEW}.problems.title`,
  noProblems: `${VIEW}.problems.none`,
  noProblemsSeen: `${VIEW}.problems.noneSeen`,
  load: `${VIEW}.load.title`,
  period: `${VIEW}.load.period`,
  hour: `${VIEW}.load.hour`,
  day: `${VIEW}.load.day`,
  week: `${VIEW}.load.week`,
  month: `${VIEW}.load.month`,
  cpu: `${VIEW}.load.cpu`,
  memory: `${VIEW}.load.memory`,
  now: `${VIEW}.load.now`,
  summary: `${VIEW}.load.summary`,
  legend: `${VIEW}.load.legend`,
  noLoad: `${VIEW}.load.empty`,
  gaps: `${VIEW}.load.gaps`,
  readingsSince: `${VIEW}.load.since`,
  noMetrics: `${VIEW}.load.absent`,
  nodes: `${VIEW}.nodes.title`,
  node: `${VIEW}.nodes.node`,
  role: `${VIEW}.nodes.role`,
  nodeCpu: `${VIEW}.nodes.cpu`,
  nodeMemory: `${VIEW}.nodes.memory`,
  nodePods: `${VIEW}.nodes.pods`,
  control: `${VIEW}.nodes.control`,
  worker: `${VIEW}.nodes.worker`,
  notReady: `${VIEW}.nodes.notReady`,
  openNodes: `${VIEW}.nodes.open`,
  nodesShown: `${VIEW}.nodes.shown`,
  noNodes: `${VIEW}.nodes.none`,
  noNodeMetrics: `${VIEW}.nodes.noMetrics`,
  cluster: `${VIEW}.cluster.title`,
  factNodes: `${VIEW}.cluster.nodes`,
  factWorkloads: `${VIEW}.cluster.workloads`,
  factPods: `${VIEW}.cluster.pods`,
  factManaged: `${VIEW}.cluster.managed`,
  factCertificate: `${VIEW}.cluster.certificate`,
  readyOf: `${VIEW}.cluster.ready`,
  podsOf: `${VIEW}.cluster.podsOf`,
  podsRunning: `${VIEW}.cluster.podsRunning`,
  managedBy: `${VIEW}.cluster.managedBy`,
  unmanaged: `${VIEW}.cluster.unmanaged`,
  validUntil: `${VIEW}.cluster.validUntil`,
  may: `${VIEW}.may.title`,
  mayAccess: `${VIEW}.may.access`,
  mayAllowed: `${VIEW}.may.allowed`,
  yes: `${VIEW}.may.yes`,
  no: `${VIEW}.may.no`,
  waiting: `${VIEW}.may.waiting`,
  refused: `${VIEW}.may.denied`,
  unchecked: `${VIEW}.may.unchecked`,
  extra: `${VIEW}.may.extra`,
  outdated: `${VIEW}.may.outdated`,
  updateRights: `${VIEW}.may.update`,
  see: `${VIEW}.may.see`,
  seeIn: `${VIEW}.may.seeIn`,
  seeElsewhere: `${VIEW}.may.seeElsewhere`,
  change: `${VIEW}.may.change`,
  changeIn: `${VIEW}.may.changeIn`,
  changeElsewhere: `${VIEW}.may.changeElsewhere`,
  all: `${VIEW}.may.all`,
  allIn: `${VIEW}.may.allIn`,
  secrets: `${VIEW}.may.secrets`,
  secretsIn: `${VIEW}.may.secretsIn`,
  terminal: `${VIEW}.may.terminal`,
  terminalIn: `${VIEW}.may.terminalIn`,
  ownAccount: `${VIEW}.may.account`,
  fileAccount: `${VIEW}.may.foreign`,
  opensSecrets: `${VIEW}.may.warning`,
  noRights: `${VIEW}.may.unread`,
  changeAccess: `${VIEW}.may.changeAccess`,
  events: `${VIEW}.events.title`,
  openEvents: 'kube.workload.view.events.open',
  noEvents: 'kube.workload.view.events.none',
  repeated: 'kube.workload.view.events.repeated',
  readsOf: `${VIEW}.reads.of`,
  readsCount: `${VIEW}.reads.count`,
  readsOne: `${VIEW}.reads.one`,
  changeReads: `${VIEW}.reads.change`,
  denied: `${VIEW}.part.denied`,
  deniedShort: `${VIEW}.part.deniedShort`,
  unread: `${VIEW}.part.unread`,
  silentPart: `${VIEW}.part.silent`,
  silent: 'kube.workload.view.silent',
  stale: 'kube.workload.view.stale',
} as const;

export type ClusterState = 'new' | 'connected' | 'silent' | 'refused' | 'error';

export type ClusterPart = 'nodes' | 'events' | 'pods' | 'metrics' | 'rights';

export type Missing = 'denied' | 'unread' | 'silent';

export type MetricsState = 'ok' | 'absent';

export type AccessLevel = 'view' | 'work' | 'full';

export type ProblemKind = 'workload' | 'node' | 'cluster';

export type LoadPeriod = 'hour' | 'day' | 'week' | 'month';

export type LoadLine = 'cpu' | 'memory';

export interface GrantedView {
  see?: boolean | null;
  change?: boolean | null;
  secrets?: boolean | null;
  terminal?: boolean | null;
  everything?: boolean | null;
  elsewhere?: boolean | null;
}

export interface AccountView {
  own: boolean;
  access: AccessLevel;
  namespaces?: string[] | null;
  secrets: boolean;
  terminal: boolean;
  granted?: GrantedView | null;
}

export interface NodeView {
  name: string;
  roles: string[];
  ready: boolean;
  cpu?: number | null;
  memory?: number | null;
  pods?: number | null;
}

export interface NodesView {
  rows: NodeView[];
  ready: number;
  total: number;
}

export interface ManagedView {
  by: string;
  count: number;
}

export interface WorkloadsView {
  ready: number;
  total: number;
  managed: ManagedView[];
}

export interface PodsView {
  running: number;
  capacity?: number | null;
}

export interface ProblemView {
  kind: ProblemKind;
  name: string;
  namespace?: string | null;
  reason: string;
  params: Record<string, number>;
  since?: string | null;
  target?: string | null;
}

export interface EventObject {
  kind: string;
  name: string;
  namespace?: string | null;
}

export interface ClusterEvent {
  at: string;
  warning: boolean;
  object: EventObject;
  reason: string;
  message: string;
  count: number;
}

export interface ClusterPage {
  id: string;
  name: string;
  server: string;
  version?: string | null;
  state: ClusterState;
  error?: string | null;
  seenAt?: string | null;
  authorityUntil?: string | null;
  account: AccountView | null;
  nodes: NodesView | null;
  namespaces: NamespacesShown;
  workloads: WorkloadsView;
  pods: PodsView | null;
  problems: ProblemView[];
  elsewhere: number;
  events: ClusterEvent[];
  silent?: string | null;
  denied: ClusterPart[];
  unread: ClusterPart[];
  metrics: MetricsState;
}

export interface LoadPoint {
  at: string;
  cpu?: number | null;
  memory?: number | null;
}

export interface ClusterLoad {
  from: string;
  to: string;
  points: LoadPoint[];
}

export const LOAD_EVERY_MS: Readonly<Record<LoadPeriod, number>> = {
  hour: 60_000,
  day: 300_000,
  week: 300_000,
  month: 300_000,
};
