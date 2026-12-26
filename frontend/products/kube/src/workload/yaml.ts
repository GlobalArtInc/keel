import type { CallError } from '@globalart/keel/meta';
import type { Translate } from './workload';

export const WORKLOAD_YAML = 'kube.workload.yaml';
export const WORKLOAD_YAML_CHECK = 'kube.workload.yaml.check';
export const WORKLOAD_YAML_APPLY = 'kube.workload.yaml.apply';
export const YAML_CHANGED_ERROR = 'kube.workload.error.yaml_changed';

const VIEW = 'kube.workload.view';
const YAML = `${VIEW}.yaml`;

export const YAML_KEYS = {
  tab: `${VIEW}.tab.yaml`,
  edit: `${VIEW}.edit`,
  title: `${YAML}.title`,
  check: `${YAML}.check`,
  discard: `${YAML}.discard`,
  copy: `${YAML}.copy`,
  copied: `${YAML}.copied`,
  copyFailed: `${YAML}.copyFailed`,
  openFresh: `${YAML}.openFresh`,
  discardTitle: `${YAML}.discardTitle`,
  discardText: `${YAML}.discardText`,
  nothing: `${YAML}.nothing`,
  changes: `${YAML}.changes`,
  field: `${YAML}.field`,
  now: `${YAML}.now`,
  after: `${YAML}.after`,
  others: `${YAML}.others`,
  shown: `${YAML}.shown`,
  pods: `${YAML}.pods`,
  podsNone: `${YAML}.podsNone`,
  podsOne: `${YAML}.podsOne`,
  podsCount: `${YAML}.podsCount`,
  podsAll: `${YAML}.podsAll`,
  podsPaused: `${YAML}.podsPaused`,
  oneAtATime: `${YAML}.way.oneAtATime`,
  gradually: `${YAML}.way.gradually`,
  together: `${YAML}.way.together`,
  onDelete: `${YAML}.way.onDelete`,
  checked: `${YAML}.checked`,
  accepted: `${YAML}.accepted`,
  apply: `${YAML}.apply`,
  cancel: `${YAML}.cancel`,
  anyway: `${YAML}.anyway`,
  undone: `${YAML}.undone`,
  keep: `${YAML}.keep`,
  keepPath: `${YAML}.keepPath`,
  copyLines: `${YAML}.copyLines`,
  unseen: `${YAML}.unseen`,
  unseenAfter: `${YAML}.unseenAfter`,
} as const;

export interface WorkloadYaml {
  text: string;
  version: string;
}

export interface YamlChange {
  path: string;
  before: string | null;
  after: string | null;
  others: string[];
}

export interface YamlPods {
  count: number | null;
  way: 'rolling' | 'together' | 'on_delete' | 'paused';
  maxUnavailable: string | null;
  maxSurge: string | null;
  partition: number | null;
}

export interface WorkloadYamlChecked {
  unchanged: boolean;
  before: string;
  after: string;
  changes: YamlChange[];
  changesTotal: number;
  pods: YamlPods | null;
  checkedAt: string;
}

export type YamlProblem = { kind: 'lost' } | { kind: 'failed'; error: CallError };

const UNSEEN = /[\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF]/g;
const LINES_NAMED = 20;

export function unseen(text: string): { count: number; lines: string } {
  let count = 0;
  const lines: number[] = [];
  text.split('\n').forEach((line, index) => {
    const found = line.match(UNSEEN)?.length ?? 0;
    if (found > 0) {
      count += found;
      lines.push(index + 1);
    }
  });
  const named = lines.slice(0, LINES_NAMED).join(', ');
  return { count, lines: lines.length > LINES_NAMED ? `${named}, \u2026` : named };
}

function keyOf(line: string): string | null {
  return /^ *(?:- )?[^\s:#-][^:]*:(?= )/.exec(line)?.[0] ?? null;
}

export function gitLines(before: string, after: string): string | null {
  const was = before.split('\n');
  const is = after.split('\n');
  if (was.length !== is.length) {
    return null;
  }
  const changed: string[] = [];
  for (const [index, line] of is.entries()) {
    if (line === was[index]) {
      continue;
    }
    const key = keyOf(line);
    if (key === null || key !== keyOf(was[index])) {
      return null;
    }
    changed.push(line);
  }
  return changed.length > 0 ? changed.join('\n') : null;
}

function pace({ way, maxSurge, maxUnavailable }: YamlPods): string {
  if (way === 'together') {
    return YAML_KEYS.together;
  }
  if (way === 'on_delete') {
    return YAML_KEYS.onDelete;
  }
  const single =
    (maxUnavailable === '1' && (maxSurge === null || maxSurge === '0')) ||
    (maxUnavailable === '0' && maxSurge === '1');
  return single ? YAML_KEYS.oneAtATime : YAML_KEYS.gradually;
}

export function podsText(pods: YamlPods, t: Translate): string {
  if (pods.way === 'paused') {
    return t(YAML_KEYS.podsPaused);
  }
  const { count } = pods;
  if (count === 0) {
    return t(YAML_KEYS.podsNone);
  }
  const how = t(pace(pods));
  if (count === null) {
    return t(YAML_KEYS.podsAll, { how });
  }
  return t(count === 1 ? YAML_KEYS.podsOne : YAML_KEYS.podsCount, { count, how });
}
