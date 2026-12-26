import type { OverviewAnswer, OverviewEntry } from '../shared/overview';

export const FLUX_OVERVIEW = 'kube.flux.overview';

const VIEW = 'kube.flux.view';

export const FLUX_KEYS = {
  title: `${VIEW}.title`,
  kind: `${VIEW}.kind`,
  count: `${VIEW}.count`,
  ready: 'kube.overview.cluster.ready',
  object: `${VIEW}.column.object`,
  reason: `${VIEW}.column.reason`,
  since: `${VIEW}.column.since`,
  revision: `${VIEW}.column.revision`,
  applied: `${VIEW}.column.applied`,
  failures: `${VIEW}.failures.title`,
  noFailures: `${VIEW}.failures.none`,
  suspended: `${VIEW}.suspended.title`,
  noSuspended: `${VIEW}.suspended.none`,
  latest: `${VIEW}.latest.title`,
  noLatest: `${VIEW}.latest.none`,
  unknownLatest: `${VIEW}.latest.unknown`,
} as const;

export interface FluxCount {
  kind: string;
  total: number;
  ready: number;
  failed: number;
  progressing: number;
  suspended: number;
  screen: string | null;
}

export type FluxNote = 'failed' | 'progressing' | 'suspended';

export interface FluxFailure extends OverviewEntry {
  reason: string | null;
  message: string | null;
  revision: string | null;
  since: string | null;
}

export interface FluxChange extends OverviewEntry {
  revision: string;
  appliedAt: string;
}

export interface FluxPage extends OverviewAnswer {
  counts: FluxCount[];
  failures: FluxFailure[];
  failed: number;
  suspended: OverviewEntry[];
  latest: FluxChange[];
  appliedUnknown: boolean;
}

export function placeOf(entry: OverviewEntry): string {
  return [entry.kind, entry.namespace].filter(Boolean).join(' · ');
}

export function entryId(entry: OverviewEntry): string {
  return [entry.kind, entry.namespace, entry.name].join('/');
}
