import type { KeelDates } from '@globalart/keel/client';
import { EMPTY_VALUE } from '@globalart/keel/renderer';
import { CERTIFICATE } from '../cluster/format';
import type { Refusal } from '../object/object';
import type { NamespacesShown } from '../shared/showing';
import { DATE } from '../shared/time';
import type { RepositoryKind } from './repository';

export const CHART_GET = 'kube.chart.get';

export const CHART_MASKS: readonly string[] = ['kube.chart.*', 'kube.release.*', 'kube.cluster.*'];

export const FIRST_VERSIONS = 10;

const VIEW = 'kube.chart.view';

export const CHART_KEYS = {
  title: `${VIEW}.title`,
  deprecated: `${VIEW}.deprecated`,
  installed: `${VIEW}.installed`,
  notInstalled: `${VIEW}.notInstalled`,
  notInstalledWhereRead: `${VIEW}.notInstalledWhereRead`,
  notInstalledWhereChosen: `${VIEW}.notInstalledWhereChosen`,
  unread: `${VIEW}.unread`,
  unreadOne: `${VIEW}.unreadOne`,
  release: `${VIEW}.release`,
  namespace: `${VIEW}.namespace`,
  version: `${VIEW}.version`,
  newVersion: `${VIEW}.newVersion`,
  newest: `${VIEW}.newest`,
  managedBy: `${VIEW}.managedBy`,
  fluxNote: `${VIEW}.fluxNote`,
  versions: `${VIEW}.versions`,
  appVersion: `${VIEW}.appVersion`,
  installedAs: `${VIEW}.installedAs`,
  published: `${VIEW}.published`,
  showAll: `${VIEW}.showAll`,
  showFewer: `${VIEW}.showFewer`,
  cut: `${VIEW}.cut`,
  install: `${VIEW}.install`,
  command: `${VIEW}.command`,
  installNote: `${VIEW}.installNote`,
  loginIndex: `${VIEW}.loginIndex`,
  loginOci: `${VIEW}.loginOci`,
  repository: `${VIEW}.repository`,
  newestVersion: `${VIEW}.newestVersion`,
  publishedOn: `${VIEW}.publishedOn`,
  kubeVersion: `${VIEW}.kubeVersion`,
  home: `${VIEW}.home`,
} as const;

export interface ChartFacts {
  id: string;
  name: string;
  description: string | null;
  version: string;
  appVersion: string | null;
  kubeVersion: string | null;
  home: string | null;
  deprecated: boolean;
  changedAt: string | null;
}

export interface ChartRepositoryName {
  id: string;
  name: string;
  kind: RepositoryKind;
  needsLogin: boolean;
}

export interface ChartCluster {
  id: string;
  name: string;
}

export interface ChartVersion {
  version: string;
  appVersion: string | null;
  createdAt: string | null;
  releases: string[];
}

export interface InstalledRelease {
  title: string;
  release: string;
  namespace: string;
  version: string | null;
  state: 'newest' | 'outdated' | 'unknown';
  newest: string | null;
  managedBy: string | null;
}

export interface ChartPage {
  chart: ChartFacts;
  repository: ChartRepositoryName;
  versions: ChartVersion[];
  versionsCut: boolean;
  cluster: ChartCluster | null;
  namespaces: NamespacesShown | null;
  refusal: Refusal | null;
  installed: InstalledRelease[];
  unread: number;
  everywhere: boolean;
  command: string;
}

export interface HomeLink {
  href: string;
  host: string;
}

export function homeLink(home: string | null): HomeLink | null {
  if (home === null) {
    return null;
  }
  try {
    const url = new URL(home);
    return url.protocol === 'https:' ? { href: url.href, host: url.host } : null;
  } catch {
    return null;
  }
}

export function publishedText(iso: string | null, dates: KeelDates): string {
  if (iso === null) {
    return EMPTY_VALUE;
  }
  const year = (value: string | Date) => dates.dayFilter(value).slice(0, 4);
  return dates.format(iso, year(iso) === year(new Date()) ? DATE : CERTIFICATE);
}
