import type { Translate } from '../workload/workload';

const VIEW = 'kube.overview.showing';

const KEYS = {
  count: `${VIEW}.count`,
  one: `${VIEW}.one`,
  pods: `${VIEW}.pods`,
  podsInOne: `${VIEW}.podsInOne`,
  elsewhere: `${VIEW}.elsewhere`,
  none: `${VIEW}.none`,
} as const;

export interface NamespacesShown {
  shown: number | null;
  read: number | null;
  total: number | null;
}

export interface OverviewParams {
  cluster: string;
  namespaces?: string;
}

export function overviewParams(given: Record<string, unknown>): OverviewParams {
  const cluster = String(given['cluster'] ?? '');
  const namespaces = given['namespaces'];
  return typeof namespaces === 'string' && namespaces !== ''
    ? { cluster, namespaces }
    : { cluster };
}

export function shownText({ shown }: NamespacesShown, t: Translate): string | null {
  if (shown === null) {
    return null;
  }
  return shown === 1 ? t(KEYS.one) : t(KEYS.count, { count: shown });
}

export function podsShownText(
  running: number,
  { shown }: NamespacesShown,
  t: Translate,
): string | null {
  if (shown === null) {
    return null;
  }
  return shown === 1 ? t(KEYS.podsInOne, { running }) : t(KEYS.pods, { running, count: shown });
}

export function noneText(elsewhere: number, usual: string, t: Translate): string {
  return t(elsewhere > 0 ? KEYS.none : usual);
}

export function elsewhereText(count: number, t: Translate): string | null {
  return count > 0 ? t(KEYS.elsewhere, { count }) : null;
}
