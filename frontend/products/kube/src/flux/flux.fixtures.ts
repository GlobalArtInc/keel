import type { Descriptor } from '@globalart/keel/meta';
import { CLUSTER_RIGHTS } from '../rights/rights';
import type { FluxPage } from './flux';

export const KUSTOMIZATION_LIST = 'kube.kustomization.list';

export const FUNCTIONS: Descriptor[] = ['kube.object.get', KUSTOMIZATION_LIST, CLUSTER_RIGHTS].map(
  (name) => ({ name }) as Descriptor,
);

const CLUSTER = { id: 'kc_1', name: 'production' };

export const FULL: FluxPage = {
  cluster: CLUSTER,
  refusal: null,
  namespaces: { shown: null, read: 24, total: 24 },
  elsewhere: 0,
  counts: [
    {
      kind: 'kustomization',
      total: 14,
      ready: 12,
      failed: 1,
      progressing: 0,
      suspended: 1,
      screen: KUSTOMIZATION_LIST,
    },
    {
      kind: 'helm_release',
      total: 8,
      ready: 6,
      failed: 1,
      progressing: 1,
      suspended: 0,
      screen: null,
    },
    { kind: 'source', total: 5, ready: 5, failed: 0, progressing: 0, suspended: 0, screen: null },
  ],
  failures: [
    {
      kind: 'Kustomization',
      name: 'apps',
      namespace: 'flux-system',
      object: 'kc_1/kustomization/flux-system/apps',
      reason: 'BuildFailed',
      message:
        'kustomize build failed: accumulating resources: accumulation err=accumulating resources from ./shop: no such file or directory',
      revision: 'main@sha1:abcdef0',
      since: '2026-12-25T16:40:00Z',
    },
    {
      kind: 'HelmRelease',
      name: 'checkout',
      namespace: 'shop',
      object: null,
      reason: null,
      message: null,
      revision: null,
      since: null,
    },
  ],
  failed: 2,
  suspended: [
    {
      kind: 'Kustomization',
      name: 'staging',
      namespace: 'flux-system',
      object: 'kc_1/kustomization/flux-system/staging',
    },
  ],
  latest: [
    {
      kind: 'Kustomization',
      name: 'infra',
      namespace: 'flux-system',
      object: 'kc_1/kustomization/flux-system/infra',
      revision: 'main@sha1:1f4c9d2',
      appliedAt: '2026-12-25T17:30:00Z',
    },
    {
      kind: 'HelmRelease',
      name: 'grafana',
      namespace: 'monitoring',
      object: null,
      revision: '8.5.1',
      appliedAt: '2026-12-24T09:12:00Z',
    },
  ],
  appliedUnknown: false,
  denied: [],
  unread: [],
};

export const HEALTHY: FluxPage = {
  ...FULL,
  counts: FULL.counts.map((count) => ({
    ...count,
    ready: count.total,
    failed: 0,
    progressing: 0,
    suspended: 0,
  })),
  failures: [],
  failed: 0,
  suspended: [],
};

export const NARROWED: FluxPage = {
  ...FULL,
  namespaces: { shown: 3, read: 24, total: 24 },
  elsewhere: 2,
};

export const PARTIAL: FluxPage = {
  ...FULL,
  failures: [],
  failed: 0,
  suspended: [],
  latest: [],
  denied: ['HelmChart'],
  unread: ['Alert'],
};

export const ABSENT: FluxPage = {
  ...HEALTHY,
  counts: [],
  latest: [],
  refusal: {
    reason: 'absent',
    title: 'Flux is not here',
    text: 'The cluster has no Flux objects',
  },
};

const LONG_NAME = 'checkout-payments-reconciliation-worker-for-the-european-region-blue-canary';

export const HUGE: FluxPage = {
  ...FULL,
  counts: FULL.counts.map((count) => ({
    ...count,
    total: 1_284_903,
    ready: 1_200_000,
    failed: 48_211,
    progressing: 9_004,
    suspended: 1_100,
  })),
  failed: 144_633,
  failures: FULL.failures.map((row) => ({
    ...row,
    name: `${LONG_NAME}-${row.name}`,
    namespace: LONG_NAME,
    message: `${LONG_NAME} `.repeat(12).trim(),
  })),
  suspended: FULL.suspended.map((row) => ({
    ...row,
    name: `${LONG_NAME}-${row.name}`,
    namespace: LONG_NAME,
  })),
  latest: FULL.latest.map((row) => ({
    ...row,
    name: `${LONG_NAME}-${row.name}`,
    revision: `refs/heads/${LONG_NAME}@sha1:abcdef0`,
  })),
};
