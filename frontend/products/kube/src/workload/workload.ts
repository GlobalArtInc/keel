export { EVENT_MASKS, callErrorOf } from '../shared/call';

export const WORKLOAD_GET = 'kube.workload.get';
export const WORKLOAD_RESTART = 'kube.workload.restart';
export const WORKLOAD_SCALE = 'kube.workload.scale';
export const WORKLOAD_POD_DELETE = 'kube.workload.pod.delete';
export const WORKLOAD_ROLLBACK = 'kube.workload.rollback';
export const WORKLOAD_LOG = 'kube.workload.log';

export const LOST_ERROR = 'kube.workload.error.lost';
export const MANAGED_ERROR = 'kube.workload.error.managed';
export const FORBIDDEN_REASON = 'kube.cluster.error.forbidden';
export const UNAUTHORIZED_REASON = 'kube.cluster.error.unauthorized';
export const NAMESPACE_REASON = 'kube.workload.error.namespace';
export const LOG_BROKEN_NOTE = 'kube.workload.log.broken';

export const POLL_MS = 10_000;
export const REPLICAS_MAX = 1000;

const VIEW = 'kube.workload.view';

export const KEYS = {
  title: `${VIEW}.title`,
  ready: `${VIEW}.ready`,
  restart: `${VIEW}.restart`,
  back: `${VIEW}.back`,
  silent: `${VIEW}.silent`,
  stale: `${VIEW}.stale`,
  unread: `${VIEW}.unread`,
  done: `${VIEW}.done`,
  doneUnread: `${VIEW}.doneUnread`,
  replicas: 'kube.workload.replicas',
  set: 'kube.workload.scale.submit',
  tabOverview: `${VIEW}.tab.overview`,
  tabPods: `${VIEW}.tab.pods`,
  tabLogs: `${VIEW}.tab.logs`,
  tabVersions: `${VIEW}.tab.versions`,
  oomSince: `${VIEW}.wrong.oomSince`,
  oomSinceOnce: `${VIEW}.wrong.oomSinceOnce`,
  oom: `${VIEW}.wrong.oom`,
  oomUnknown: `${VIEW}.wrong.oomUnknown`,
  oomHintGit: `${VIEW}.wrong.oomHintGit`,
  oomHint: `${VIEW}.wrong.oomHint`,
  imagePull: `${VIEW}.wrong.imagePull`,
  imagePullHint: `${VIEW}.wrong.imagePullHint`,
  containerConfig: `${VIEW}.wrong.containerConfig`,
  crashLoop: `${VIEW}.wrong.crashLoop`,
  crashLoopCount: `${VIEW}.wrong.crashLoopCount`,
  crashHint: `${VIEW}.wrong.crashHint`,
  noRoom: `${VIEW}.wrong.noRoom`,
  noRoomHint: `${VIEW}.wrong.noRoomHint`,
  probe: `${VIEW}.wrong.probe`,
  openLogs: `${VIEW}.wrong.openLogs`,
  manages: `${VIEW}.managed.manages`,
  undoes: `${VIEW}.managed.undoes`,
  undoesWithin: `${VIEW}.managed.undoesWithin`,
  keep: `${VIEW}.managed.keep`,
  keepPath: `${VIEW}.managed.keepPath`,
  sourceUnread: `${VIEW}.managed.unread`,
  managedBy: `${VIEW}.managed.title`,
  source: `${VIEW}.managed.source`,
  file: `${VIEW}.managed.file`,
  lastCheck: `${VIEW}.managed.lastCheck`,
  nextCheck: `${VIEW}.managed.nextCheck`,
  noDifferences: `${VIEW}.managed.noDifferences`,
  notApplied: `${VIEW}.managed.notApplied`,
  setBack: `${VIEW}.scale.back`,
  setBackWithin: `${VIEW}.scale.backWithin`,
  settings: `${VIEW}.spec.settings`,
  image: `${VIEW}.spec.image`,
  version: `${VIEW}.spec.version`,
  beforeIt: `${VIEW}.spec.beforeIt`,
  memoryForPod: `${VIEW}.spec.memory`,
  cpuForPod: `${VIEW}.spec.cpu`,
  replaced: `${VIEW}.spec.replaced`,
  sinceWhen: `${VIEW}.spec.sinceWhen`,
  todayAt: `${VIEW}.spec.todayAt`,
  dateAt: `${VIEW}.spec.dateAt`,
  asked: `${VIEW}.spec.asked`,
  nothingAsked: `${VIEW}.spec.nothingAsked`,
  atMost: `${VIEW}.spec.atMost`,
  noLimit: `${VIEW}.spec.noLimit`,
  core: `${VIEW}.spec.core`,
  cores: `${VIEW}.spec.cores`,
  oneAtATime: `${VIEW}.spec.oneAtATime`,
  gradually: `${VIEW}.spec.gradually`,
  graduallyLimits: `${VIEW}.spec.graduallyLimits`,
  allAtOnce: `${VIEW}.spec.allAtOnce`,
  onDelete: `${VIEW}.spec.onDelete`,
  pods: `${VIEW}.pods.title`,
  pod: `${VIEW}.pods.pod`,
  state: `${VIEW}.pods.state`,
  node: `${VIEW}.pods.node`,
  age: `${VIEW}.pods.age`,
  cpu: `${VIEW}.pods.cpu`,
  memory: `${VIEW}.pods.memory`,
  memoryOf: `${VIEW}.pods.memoryOf`,
  restarts: `${VIEW}.pods.restarts`,
  openPods: `${VIEW}.pods.open`,
  noPods: `${VIEW}.pods.none`,
  podsShown: `${VIEW}.pods.shown`,
  deletePod: `${VIEW}.pods.delete`,
  events: `${VIEW}.events.title`,
  when: `${VIEW}.events.when`,
  what: `${VIEW}.events.what`,
  openEvents: `${VIEW}.events.open`,
  noEvents: `${VIEW}.events.none`,
  repeated: `${VIEW}.events.repeated`,
  versions: `${VIEW}.versions.title`,
  number: `${VIEW}.versions.number`,
  made: `${VIEW}.versions.made`,
  runsNow: `${VIEW}.versions.current`,
  goBack: `${VIEW}.versions.back`,
  noVersions: `${VIEW}.versions.none`,
  logPod: `${VIEW}.logs.pod`,
  logContainer: `${VIEW}.logs.container`,
  logPrevious: `${VIEW}.logs.previous`,
  logAll: `${VIEW}.logs.all`,
  logSome: `${VIEW}.logs.some`,
  logRefused: `${VIEW}.logs.refused`,
  logNoPod: `${VIEW}.logs.none`,
  restartTitle: `${VIEW}.confirm.restartTitle`,
  restartText: 'kube.workload.confirm.restart',
  deleteTitle: `${VIEW}.confirm.deleteTitle`,
  deleteText: `${VIEW}.confirm.deleteText`,
  deleteLabel: `${VIEW}.confirm.delete`,
  backTitle: `${VIEW}.confirm.backTitle`,
  backText: `${VIEW}.confirm.backText`,
  managedTitle: `${VIEW}.confirm.managedTitle`,
  managedScale: `${VIEW}.confirm.managedScale`,
  managedBack: `${VIEW}.confirm.managedBack`,
  managedChange: `${VIEW}.confirm.managedChange`,
  changeAnyway: `${VIEW}.confirm.changeAnyway`,
} as const;

export type Offer = 'restart' | 'scale' | 'delete_pod' | 'rollback';

export type Status = 'ready' | 'progress' | 'failed' | 'stopped' | 'unknown';

export type Tone = 'success' | 'warning' | 'danger' | 'muted';

export interface ImageView {
  image: string;
  version: string | null;
}

export interface TroubleView {
  pod: string;
  key: string;
  container: string | null;
  text: string | null;
  restarts: number;
  since: string | null;
}

export interface ContainerView {
  name: string;
  init: boolean;
  ready: boolean;
  restarts: number;
  state: 'waiting' | 'running' | 'ended';
  reason: string | null;
  text: string | null;
  at: string | null;
}

export interface PodView {
  name: string;
  uid: string;
  phase: string;
  ready: boolean;
  closing: boolean;
  current: boolean;
  trouble: string | null;
  node: string | null;
  restarts: number;
  createdAt: string | null;
  cpu: number | null;
  memory: number | null;
  containers: ContainerView[];
}

export interface EventView {
  kind: string;
  name: string;
  warning: boolean;
  reason: string;
  text: string;
  count: number;
  firstAt: string | null;
  lastAt: string | null;
}

export interface VersionView {
  number: number;
  images: ImageView[];
  createdAt: string | null;
  current: boolean;
}

export interface ResourcesView {
  container: string;
  cpuRequest: string | null;
  cpuLimit: string | null;
  memoryRequest: string | null;
  memoryLimit: string | null;
}

export interface StrategyView {
  way: string;
  maxSurge: string | null;
  maxUnavailable: string | null;
}

export interface ManagerView {
  tool: string;
  name: string | null;
  namespace: string | null;
  address: string | null;
  path: string | null;
  reference: string | null;
  revision: string | null;
  ready: boolean | null;
  intervalSeconds: number | null;
  checkedAt: string | null;
  nextCheckAt: string | null;
}

export interface WorkloadPage {
  id: string;
  clusterId: string;
  cluster: string;
  namespace: string;
  kind: string;
  name: string;
  live: boolean;
  reason: string | null;
  seenAt: string;
  status: Status;
  ready: number;
  wanted: number;
  replicas: number | null;
  createdAt: string | null;
  changedAt: string | null;
  images: ImageView[];
  actions: Offer[];
  actionsReason: string | null;
  troubles: TroubleView[];
  pods: PodView[];
  podsTotal: number;
  podsReason: string | null;
  usageReason: string | null;
  events: EventView[];
  eventsReason: string | null;
  versions: VersionView[];
  versionsReason: string | null;
  resources: ResourcesView[];
  strategy: StrategyView | null;
  specReason: string | null;
  manager: ManagerView | null;
  managerReason: string | null;
  imageUpdater: boolean;
}

export interface WorkloadDone {
  id: string;
  status: Status;
  ready: number;
  wanted: number;
  seen: boolean;
}

export interface LogChoice {
  pod: string | null;
  container: string;
  previous: boolean;
}

export interface LogAsk {
  pod: string;
  container: string;
  previous: boolean;
}

export interface LogContainer {
  name: string;
  init: boolean;
  ready: boolean;
  restarts: number;
  state?: ContainerView['state'];
}

export interface LogPod {
  name: string;
  containers: readonly LogContainer[];
}

export interface LogSource {
  func: string;
  id: string;
  params(choice: LogAsk, since: string | null, tail: number | null): Record<string, unknown>;
}

export function workloadLog(id: string): LogSource {
  return {
    func: WORKLOAD_LOG,
    id,
    params: (choice, since, tail) => ({
      id,
      ...choice,
      ...(since === null ? {} : { since }),
      ...(tail === null ? {} : { tail }),
    }),
  };
}

export type Translate = (key: string, params?: Record<string, unknown>) => string;
