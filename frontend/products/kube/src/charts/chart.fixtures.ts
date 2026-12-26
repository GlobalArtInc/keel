import type { Descriptor } from '@globalart/keel/meta';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { CHART_GET, type ChartPage, type ChartVersion } from './chart';
import { REPOSITORY_LIST } from './repository';

const CLUSTER = { id: '01900000-0000-7000-8000-000000000084', name: 'production' };

const NUMBERS = [
  '4.2.1',
  '4.2.0',
  '4.1.3',
  '4.1.2',
  '4.1.1',
  '4.1.0',
  '4.0.0',
  '3.9.2',
  '3.9.1',
  '3.9.0',
  '3.8.0',
  '3.7.0',
];

const VERSIONS: ChartVersion[] = NUMBERS.map((version, index) => ({
  version,
  appVersion: `2.${NUMBERS.length - index}.0`,
  createdAt: `2026-12-${String(24 - index).padStart(2, '0')}T10:00:00Z`,
  releases: version === '4.2.1' ? ['shop-reports'] : version === '4.1.0' ? ['shop'] : [],
}));

export const CHART: ChartPage = {
  chart: {
    id: '01900000-0000-7000-8000-000000000861',
    name: 'storefront',
    description: 'Storefront of a shop, single or with replicas',
    version: '4.2.1',
    appVersion: '2.12.0',
    kubeVersion: '>=1.28.0',
    home: 'https://storefront.example.com/docs',
    deprecated: false,
    changedAt: '2026-12-09T10:00:00Z',
  },
  repository: {
    id: '01900000-0000-7000-8000-000000000862',
    name: 'shop',
    kind: 'index',
    needsLogin: false,
  },
  versions: VERSIONS,
  versionsCut: false,
  cluster: CLUSTER,
  namespaces: { shown: null, read: 12, total: 12 },
  refusal: null,
  installed: [
    {
      title: 'shop',
      release: 'shop',
      namespace: 'shop',
      version: '4.1.0',
      state: 'outdated',
      newest: '4.2.1',
      managedBy: 'flux',
    },
    {
      title: 'shop-reports',
      release: 'shop-reports',
      namespace: 'reports',
      version: '4.2.1',
      state: 'newest',
      newest: null,
      managedBy: null,
    },
  ],
  unread: 0,
  everywhere: true,
  command: [
    'helm upgrade --install storefront storefront \\',
    '  --repo https://charts.example.com/shop \\',
    '  --version 4.2.1 \\',
    '  --namespace storefront --create-namespace',
  ].join('\n'),
};

export const LOCKED_CHART: ChartPage = {
  ...CHART,
  repository: { ...CHART.repository, needsLogin: true },
};

export const LOCKED_REGISTRY_CHART: ChartPage = {
  ...CHART,
  repository: { ...CHART.repository, kind: 'oci', needsLogin: true },
  command: [
    'helm upgrade --install storefront oci://registry.example.com/charts/storefront \\',
    '  --version 4.2.1 \\',
    '  --namespace storefront --create-namespace',
  ].join('\n'),
};

export const DEPRECATED_CHART: ChartPage = {
  ...CHART,
  chart: { ...CHART.chart, deprecated: true, home: 'http://storefront.example.com' },
  versionsCut: true,
};

export const NOT_INSTALLED_CHART: ChartPage = {
  ...CHART,
  versions: VERSIONS.slice(0, 3).map((row) => ({ ...row, releases: [] })),
  installed: [],
};

export const PARTLY_READ_CHART: ChartPage = {
  ...NOT_INSTALLED_CHART,
  everywhere: false,
};

export const CHOSEN_CHART: ChartPage = {
  ...PARTLY_READ_CHART,
  namespaces: { shown: 2, read: 12, total: 12 },
};

export const UNREAD_CHART: ChartPage = {
  ...NOT_INSTALLED_CHART,
  unread: 12,
};

export const NAMESAKES_CHART: ChartPage = {
  ...CHART,
  versions: VERSIONS.map((row) => ({
    ...row,
    releases: row.version === '4.1.0' ? ['reports/shop', 'shop/shop'] : [],
  })),
  installed: ['reports', 'shop'].map((namespace) => ({
    ...CHART.installed[0],
    title: `${namespace}/shop`,
    namespace,
  })),
  unread: 1,
};

export const NO_CLUSTER_CHART: ChartPage = {
  ...NOT_INSTALLED_CHART,
  cluster: null,
  namespaces: null,
};

export const REFUSED_CHART: ChartPage = {
  ...CHART,
  versions: VERSIONS.map((row) => ({ ...row, releases: [] })),
  installed: [],
  refusal: {
    reason: 'secrets_off',
    title: 'Secrets are closed',
    text: 'Keel reads releases from Secrets, and reading them is not allowed for this cluster',
  },
};

const LONG = 'storefront-with-a-very-long-name-that-goes-on-and-on-for-the-sake-of-the-layout';

export const LONG_CHART: ChartPage = {
  ...CHART,
  chart: {
    ...CHART.chart,
    name: LONG,
    description: `${LONG} ${LONG}`,
    home: `https://${LONG.slice(0, 60)}.example.com`,
  },
  repository: { ...CHART.repository, name: LONG },
  installed: CHART.installed.map((row) => ({
    ...row,
    title: `${LONG}-${row.release}`,
    release: `${LONG}-${row.release}`,
    namespace: LONG,
  })),
  command: `helm upgrade --install ${LONG} ${LONG} --repo https://charts.example.com/${LONG}`,
};

export const CHART_FUNCTIONS: Descriptor[] = [
  CHART_GET,
  REPOSITORY_LIST,
  CLUSTER_EDIT,
  CLUSTER_RIGHTS,
].map((name) => ({ name }) as Descriptor);
