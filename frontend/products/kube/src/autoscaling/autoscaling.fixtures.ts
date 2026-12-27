import type { Descriptor } from '@globalart/keel/meta';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { PENDING_POD_LIST, type AutoscalingPage } from './autoscaling';

export const HPA_LIST = 'kube.horizontal_pod_autoscaler.list';

export const FUNCTIONS: Descriptor[] = [
  'kube.object.get',
  PENDING_POD_LIST,
  HPA_LIST,
  CLUSTER_RIGHTS,
].map((name) => ({ name }) as Descriptor);

const CLUSTER = { id: 'kc_1', name: 'production' };
const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

export const FULL: AutoscalingPage = {
  cluster: CLUSTER,
  refusal: null,
  namespaces: { shown: null, read: 24, total: 24 },
  elsewhere: 0,
  counts: [
    { kind: 'horizontal', total: 12, limited: 1, broken: 1, paused: 0, screen: HPA_LIST },
    { kind: 'vertical', total: 3, limited: 0, broken: 0, paused: 0, screen: null },
    { kind: 'scaled_object', total: 4, limited: 0, broken: 0, paused: 1, screen: null },
  ],
  attention: [
    {
      kind: 'horizontal',
      name: 'checkout',
      namespace: 'shop',
      object: 'kc_1/horizontal_pod_autoscaler/shop/checkout',
      target: 'Deployment/checkout',
      state: 'broken',
      text: 'the HPA was unable to compute the replica count: missing request for cpu',
      current: 2,
      max: 5,
    },
    {
      kind: 'horizontal',
      name: 'api',
      namespace: 'shop',
      object: 'kc_1/horizontal_pod_autoscaler/shop/api',
      target: 'Deployment/api',
      state: 'limited',
      text: 'the desired replica count is more than the maximum replica count',
      current: 5,
      max: 5,
    },
    {
      kind: 'scaled_object',
      name: 'mailer',
      namespace: 'jobs',
      object: null,
      target: 'Deployment/mailer',
      state: 'paused',
      text: null,
      current: null,
      max: null,
    },
  ],
  pending: {
    total: 2,
    unscheduled: 1,
    elsewhere: 0,
    rows: [
      {
        name: 'importer-0',
        namespace: 'data',
        object: 'kc_1/pod/data/importer-0',
        reason: 'Unschedulable',
        message: '0/4 nodes are available: 4 Insufficient memory',
        cpu: 0.5,
        memory: 8 * GIB,
        since: '2026-12-25T12:00:00Z',
      },
      {
        name: 'mailer-7d9f',
        namespace: 'jobs',
        object: null,
        reason: 'ImagePullBackOff',
        message: null,
        cpu: null,
        memory: 128 * MIB,
        since: '2026-12-25T17:00:00Z',
      },
    ],
  },
  denied: [],
  unread: [],
};

export const HEALTHY: AutoscalingPage = {
  ...FULL,
  counts: FULL.counts.map((count) => ({ ...count, limited: 0, broken: 0, paused: 0 })),
  attention: [],
  pending: { total: 0, unscheduled: 0, elsewhere: 0, rows: [] },
};

export const NARROWED: AutoscalingPage = {
  ...HEALTHY,
  namespaces: { shown: 1, read: 24, total: 24 },
  elsewhere: 2,
  pending: { ...HEALTHY.pending, elsewhere: 1 },
};

export const PARTIAL: AutoscalingPage = {
  ...FULL,
  counts: FULL.counts.filter((count) => count.kind === 'horizontal'),
  attention: [],
  pending: { total: 0, unscheduled: 0, elsewhere: 0, rows: [] },
  denied: ['pods'],
  unread: ['scaled_object'],
};

export const ABSENT: AutoscalingPage = {
  ...HEALTHY,
  counts: [],
  refusal: {
    reason: 'absent',
    title: 'Nothing to scale with',
    text: 'The cluster has no autoscaler that Keel knows',
  },
};

const LONG_NAME = 'checkout-payments-reconciliation-worker-for-the-european-region-blue-canary';

export const HUGE: AutoscalingPage = {
  ...FULL,
  counts: FULL.counts.map((count) => ({
    ...count,
    total: 1_284_903,
    limited: 48_211,
    broken: 9_004,
    paused: 1_100,
  })),
  attention: FULL.attention.map((row) => ({
    ...row,
    name: `${LONG_NAME}-${row.name}`,
    namespace: LONG_NAME,
    target: `Deployment/${LONG_NAME}`,
    current: row.current === null ? null : 100_000,
    max: row.max === null ? null : 100_000,
  })),
  pending: {
    total: 12_480,
    unscheduled: 9_311,
    elsewhere: 0,
    rows: FULL.pending.rows.map((row) => ({
      ...row,
      name: `${LONG_NAME}-${row.name}`,
      namespace: LONG_NAME,
      message: row.message === null ? null : `${row.message}. `.repeat(8).trim(),
      cpu: 128,
      memory: 1024 * GIB,
    })),
  },
};
