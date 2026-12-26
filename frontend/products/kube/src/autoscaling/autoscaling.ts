import type { OverviewAnswer, OverviewEntry } from '../shared/overview';

export const AUTOSCALING_OVERVIEW = 'kube.autoscaling.overview';
export const PENDING_POD_LIST = 'kube.pending_pod.list';
export const PODS_PART = 'pods';

export const KIND_NAMES: Readonly<Record<string, string>> = {
  horizontal: 'HorizontalPodAutoscaler',
  vertical: 'VerticalPodAutoscaler',
  scaled_object: 'ScaledObject',
  scaled_job: 'ScaledJob',
};

const VIEW = 'kube.autoscaling.view';

export const AUTOSCALING_KEYS = {
  title: `${VIEW}.title`,
  kind: `${VIEW}.kind`,
  state: `${VIEW}.state`,
  count: `${VIEW}.count`,
  attention: `${VIEW}.attention.title`,
  nothing: `${VIEW}.attention.none`,
  object: `${VIEW}.attention.object`,
  target: `${VIEW}.attention.target`,
  stateColumn: `${VIEW}.attention.state`,
  replicas: `${VIEW}.attention.replicas`,
  replicasOf: `${VIEW}.attention.of`,
  pending: `${VIEW}.pending.title`,
  noPending: `${VIEW}.pending.none`,
  summary: `${VIEW}.pending.summary`,
  pod: `${VIEW}.pending.pod`,
  reason: `${VIEW}.pending.reason`,
  cpu: `${VIEW}.pending.cpu`,
  memory: `${VIEW}.pending.memory`,
  waiting: `${VIEW}.pending.waiting`,
  allPending: `${VIEW}.pending.all`,
  minutes: `${VIEW}.waited.minutes`,
  hours: `${VIEW}.waited.hours`,
  days: `${VIEW}.waited.days`,
  core: 'kube.workload.view.spec.core',
  cores: 'kube.workload.view.spec.cores',
} as const;

export type AutoscalerState = 'limited' | 'broken' | 'paused';

export interface AutoscalerCount {
  kind: string;
  total: number;
  limited: number;
  broken: number;
  paused: number;
  screen: string | null;
}

export interface Autoscaler extends OverviewEntry {
  target: string;
  state: AutoscalerState;
  text: string | null;
  current: number | null;
  max: number | null;
}

export interface PendingPod {
  name: string;
  namespace: string;
  object: string | null;
  reason: string;
  message: string | null;
  cpu: number | null;
  memory: number | null;
  since: string;
}

export interface Pending {
  total: number;
  unscheduled: number;
  elsewhere: number;
  rows: PendingPod[];
}

export interface AutoscalingPage extends OverviewAnswer {
  counts: AutoscalerCount[];
  attention: Autoscaler[];
  pending: Pending;
}
