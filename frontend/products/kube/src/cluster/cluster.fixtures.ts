import type { Descriptor } from '@globalart/keel/meta';
import {
  CLUSTER_ACCESS,
  CLUSTER_DELETE,
  CLUSTER_EDIT,
  CLUSTER_LIST,
  CLUSTER_RECHECK,
  EVENT_LIST,
  NODE_LIST,
  type AccountView,
  type ClusterLoad,
  type ClusterPage,
  type NodeView,
} from './cluster';
import { CLUSTER_RIGHTS } from '../rights/rights';

export const PROBLEM_TEXTS = {
  kube: {
    cluster: {
      problem: {
        out_of_memory: '{ready} of {wanted} pods are ready',
        'out_of_memory.advice': 'A pod keeps running out of memory. Raise its limit',
        node_memory: 'memory is {percent} % full',
        'node_memory.advice': 'New pods may not fit. Move something away or add a node',
      },
    },
  },
};

export function offered(...names: string[]): Descriptor[] {
  return names.map((name) => ({ name }) as Descriptor);
}

const LIST = {
  name: CLUSTER_LIST,
  ui: {
    title: 'kube.cluster.list.title',
    columns: [{ key: 'name', type: 'text', primary: true }],
    actions: [
      {
        id: 'disconnect',
        role: 'button',
        function: CLUSTER_DELETE,
        icon: 'unlink',
        params: { id: '$id' },
        confirm: { destructive: true, input: 'name' },
      },
    ],
  },
} as unknown as Descriptor;

export const FUNCTIONS: Descriptor[] = [
  LIST,
  ...offered(
    CLUSTER_DELETE,
    CLUSTER_EDIT,
    CLUSTER_RECHECK,
    CLUSTER_ACCESS,
    CLUSTER_RIGHTS,
    NODE_LIST,
    EVENT_LIST,
    'kube.workload.get',
  ),
];

export function node(name: string, change: Partial<NodeView> = {}): NodeView {
  return { name, roles: ['worker'], ready: true, cpu: 0.38, memory: 0.64, pods: 10, ...change };
}

const ACCOUNT: AccountView = {
  own: true,
  access: 'work',
  namespaces: ['shop', 'data'],
  secrets: false,
  terminal: false,
  granted: { see: true, change: true, secrets: false, terminal: false },
};

export const FULL: ClusterPage = {
  id: 'kc_1',
  name: 'production',
  server: 'https://198.51.100.50:6443',
  version: '1.34.2',
  state: 'connected',
  seenAt: '2026-12-25T17:40:00Z',
  authorityUntil: '2027-08-04T10:00:00Z',
  account: ACCOUNT,
  nodes: {
    rows: [
      node('eu-1', { roles: ['control-plane'], cpu: 0.22, memory: 0.51, pods: 11 }),
      node('eu-2'),
      node('eu-3', { cpu: 0.47, memory: 0.88, pods: 12 }),
      node('eu-4', { cpu: 0.31, memory: 0.57, pods: 9 }),
    ],
    ready: 4,
    total: 4,
  },
  namespaces: { shown: null, read: 24, total: 24 },
  workloads: { ready: 6, total: 7, managed: [{ by: 'flux', count: 6 }] },
  pods: { running: 42, capacity: 440 },
  problems: [
    {
      kind: 'workload',
      name: 'checkout',
      namespace: 'shop',
      reason: 'kube.cluster.problem.out_of_memory',
      params: { ready: 2, wanted: 3 },
      since: '2026-12-25T16:58:00Z',
      target: 'wl_1',
    },
    {
      kind: 'node',
      name: 'eu-3',
      reason: 'kube.cluster.problem.node_memory',
      params: { percent: 88 },
      since: '2026-12-25T15:20:00Z',
    },
  ],
  elsewhere: 0,
  events: [
    {
      at: '2026-12-25T17:36:00Z',
      warning: true,
      object: { kind: 'Pod', name: 'checkout', namespace: 'shop' },
      reason: 'OOMKilled',
      message: 'a pod was stopped, out of memory',
      count: 1,
    },
    {
      at: '2026-12-25T17:35:00Z',
      warning: false,
      object: { kind: 'Pod', name: 'checkout', namespace: 'shop' },
      reason: 'Started',
      message: 'a pod started on eu-3',
      count: 1,
    },
  ],
  denied: [],
  unread: [],
  metrics: 'ok',
};

export const HEALTHY: ClusterPage = {
  ...FULL,
  workloads: { ready: 7, total: 7, managed: [] },
  problems: [],
};

export const NARROWED: ClusterPage = {
  ...FULL,
  namespaces: { shown: 3, read: 24, total: 24 },
  pods: { running: 12, capacity: null },
  elsewhere: 2,
};

export const LEFT_OUT_NAMESPACES: ClusterPage = {
  ...FULL,
  namespaces: { shown: null, read: 20, total: 24 },
};

export const UNCOUNTED_NAMESPACES: ClusterPage = {
  ...FULL,
  namespaces: { shown: null, read: 20, total: null },
};

export const SILENT: ClusterPage = {
  ...FULL,
  state: 'silent',
  silent: 'kube.cluster.error.unreachable',
  account: { ...ACCOUNT, granted: { see: null, change: null, secrets: null, terminal: null } },
  nodes: null,
  pods: null,
  events: [],
  unread: ['nodes', 'metrics', 'pods', 'events', 'rights'],
};

export const DENIED: ClusterPage = {
  ...FULL,
  account: {
    own: false,
    access: 'view',
    namespaces: ['shop'],
    secrets: false,
    terminal: false,
    granted: { see: true, change: false, secrets: false, terminal: false },
  },
  nodes: null,
  pods: null,
  events: [],
  denied: ['nodes', 'events', 'pods', 'metrics'],
};

export const TERMINAL_WAITING: ClusterPage = {
  ...FULL,
  account: { ...ACCOUNT, terminal: true },
};

export const UNREAD: ClusterPage = {
  ...FULL,
  account: null,
  nodes: null,
  events: [],
  unread: ['nodes', 'events'],
};

export const NO_METRICS: ClusterPage = {
  ...FULL,
  nodes: {
    rows: [node('eu-1', { roles: ['control-plane'], cpu: null, memory: null })],
    ready: 1,
    total: 1,
  },
  metrics: 'absent',
};

export const WAITING: ClusterPage = {
  ...FULL,
  account: { ...ACCOUNT, access: 'full', granted: { see: true, change: false, secrets: false } },
};

export const LEFTOVER: ClusterPage = {
  ...FULL,
  account: {
    ...ACCOUNT,
    access: 'view',
    namespaces: null,
    granted: { see: true, change: true, secrets: true },
  },
};

export const EXTRA_RIGHTS: ClusterPage = {
  ...FULL,
  account: {
    ...ACCOUNT,
    namespaces: null,
    granted: { see: true, change: true, secrets: false, terminal: false, everything: true },
  },
};

export const REFUSED_FILE: ClusterPage = {
  ...FULL,
  account: { ...ACCOUNT, own: false, granted: { see: true, change: false, secrets: false } },
};

export const UNCHECKED: ClusterPage = {
  ...FULL,
  account: { ...ACCOUNT, granted: { see: null, change: null, secrets: null } },
  unread: ['rights'],
};

const STEP = 900_000;
const START = Date.parse('2026-12-24T17:45:00Z');

export const LOAD: ClusterLoad = {
  from: '2026-12-24T17:45:00Z',
  to: '2026-12-25T17:45:00Z',
  points: Array.from({ length: 96 }, (_, index) => ({
    at: new Date(START + index * STEP).toISOString(),
    cpu: (30 + ((index * 7) % 13)) / 100,
    memory: (60 + (index % 6)) / 100,
  })),
};

export const EMPTY_LOAD: ClusterLoad = { ...LOAD, points: LOAD.points.map(({ at }) => ({ at })) };
