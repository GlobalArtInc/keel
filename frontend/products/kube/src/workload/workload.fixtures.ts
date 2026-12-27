import type { PodView, WorkloadPage } from './workload';
import type { WorkloadYaml, WorkloadYamlChecked } from './yaml';

export const SICK_POD = 'checkout-6d9f7c-p7d5s';

export function pod(name: string, change: Partial<PodView> = {}): PodView {
  return {
    name,
    uid: `uid-${name}`,
    phase: 'Running',
    ready: true,
    closing: false,
    current: true,
    trouble: null,
    node: 'eu-2',
    restarts: 0,
    createdAt: '2026-12-25T16:58:00Z',
    cpu: 0.1,
    memory: 212 * 1024 * 1024,
    containers: [
      {
        name: 'checkout',
        init: false,
        ready: true,
        restarts: 0,
        state: 'running',
        reason: null,
        text: null,
        at: '2026-12-25T16:58:00Z',
      },
    ],
    ...change,
  };
}

const SICK = pod(SICK_POD, {
  ready: false,
  trouble: 'out_of_memory',
  node: 'eu-3',
  restarts: 6,
  memory: null,
  containers: [
    {
      name: 'checkout',
      init: false,
      ready: false,
      restarts: 6,
      state: 'waiting',
      reason: 'CrashLoopBackOff',
      text: null,
      at: null,
    },
  ],
});

export const HEALTHY: WorkloadPage = {
  id: 'wl_1',
  clusterId: 'kc_1',
  cluster: 'production',
  namespace: 'shop',
  kind: 'Deployment',
  name: 'checkout',
  live: true,
  reason: null,
  seenAt: '2026-12-25T17:36:00Z',
  status: 'ready',
  ready: 3,
  wanted: 3,
  replicas: 3,
  createdAt: '2026-12-01T10:00:00Z',
  changedAt: '2026-12-25T16:58:00Z',
  images: [{ image: 'registry.example.com/shop/checkout:3.8.1', version: '3.8.1' }],
  actions: ['restart', 'scale', 'delete_pod', 'rollback'],
  actionsReason: null,
  troubles: [],
  pods: [
    pod('checkout-6d9f7c-4kqzt'),
    pod('checkout-6d9f7c-8xw2m', { node: 'eu-4' }),
    pod('checkout-6d9f7c-p7d5s', { node: 'eu-3' }),
  ],
  podsTotal: 3,
  podsReason: null,
  usageReason: null,
  events: [
    {
      kind: 'Pod',
      name: SICK_POD,
      warning: true,
      reason: 'OOMKilled',
      text: 'stopped, out of memory',
      count: 1,
      firstAt: '2026-12-25T17:36:00Z',
      lastAt: '2026-12-25T17:36:00Z',
    },
  ],
  eventsReason: null,
  versions: [
    {
      number: 8,
      images: [{ image: 'registry.example.com/shop/checkout:3.8.1', version: '3.8.1' }],
      createdAt: '2026-12-25T16:58:00Z',
      current: true,
    },
    {
      number: 7,
      images: [{ image: 'registry.example.com/shop/checkout:3.8.0', version: '3.8.0' }],
      createdAt: '2026-12-23T11:20:00Z',
      current: false,
    },
  ],
  versionsReason: null,
  resources: [
    {
      container: 'checkout',
      cpuRequest: '100m',
      cpuLimit: null,
      memoryRequest: '128Mi',
      memoryLimit: '256Mi',
    },
  ],
  strategy: { way: 'RollingUpdate', maxSurge: '1', maxUnavailable: '0' },
  specReason: null,
  manager: null,
  managerReason: null,
  imageUpdater: false,
};

export const TROUBLED: WorkloadPage = {
  ...HEALTHY,
  status: 'failed',
  ready: 2,
  pods: [SICK, HEALTHY.pods[0], HEALTHY.pods[1]],
  troubles: [
    {
      pod: SICK_POD,
      key: 'out_of_memory',
      container: 'checkout',
      text: null,
      restarts: 6,
      since: '2026-12-25T16:58:00Z',
    },
  ],
};

export const MANAGED: WorkloadPage = {
  ...TROUBLED,
  manager: {
    tool: 'flux',
    name: 'apps',
    namespace: 'flux-system',
    address: 'https://git.example.com/platform/clusters',
    path: 'apps/shop/checkout.yaml',
    reference: 'main',
    revision: 'main@sha1:0f3c',
    ready: true,
    intervalSeconds: 600,
    checkedAt: '2026-12-25T17:34:00Z',
    nextCheckAt: '2026-12-25T17:44:00Z',
  },
};

export const MANAGER_LEFT_OUT: WorkloadPage = {
  ...MANAGED,
  manager: {
    ...MANAGED.manager!,
    address: null,
    path: null,
    reference: null,
    revision: null,
    ready: null,
    intervalSeconds: null,
    checkedAt: null,
    nextCheckAt: null,
  },
  managerReason: 'kube.object.refusal.left_out.text',
};

export const SILENT: WorkloadPage = {
  ...HEALTHY,
  live: false,
  reason: 'kube.cluster.error.unreachable',
  pods: [],
  podsTotal: 0,
  events: [],
  versions: [],
  resources: [],
  strategy: null,
};

export const PARTIAL: WorkloadPage = {
  ...HEALTHY,
  eventsReason: 'kube.cluster.error.forbidden',
  events: [],
  usageReason: 'kube.cluster.error.metrics',
  specReason: 'kube.cluster.error.timeout',
  resources: [],
  strategy: null,
  managerReason: 'kube.workload.source.partial',
};

function manifest(limit: string): string {
  return [
    'apiVersion: apps/v1',
    'kind: Deployment',
    'metadata:',
    '  name: checkout',
    '  namespace: shop',
    'spec:',
    '  replicas: 3',
    '  template:',
    '    spec:',
    '      containers:',
    '        - name: checkout',
    '          image: registry.example.com/shop/checkout:3.8.1',
    '          resources:',
    '            limits:',
    `              memory: ${limit}`,
    '          env:',
    '            - name: API_KEY',
    '              value: sample-env-value',
    '',
  ].join('\n');
}

export const OPENED: WorkloadYaml = { text: manifest('256Mi'), version: '41' };

export const EDITED = manifest('512Mi');

export const CHECKED: WorkloadYamlChecked = {
  unchanged: false,
  before: OPENED.text,
  after: EDITED,
  changes: [
    {
      path: 'spec.template.spec.containers[checkout].resources.limits.memory',
      before: '256Mi',
      after: '512Mi',
      others: ['kustomize-controller'],
    },
  ],
  changesTotal: 1,
  risks: [],
  pods: { count: 3, way: 'rolling', maxUnavailable: '0', maxSurge: '1', partition: null },
  checkedAt: '2026-12-25T17:39:00Z',
};

export const RISKY_CHECKED: WorkloadYamlChecked = {
  ...CHECKED,
  after: [
    OPENED.text.trimEnd(),
    '          securityContext:',
    '            privileged: true',
    '      volumes:',
    '        - name: node-logs',
    '          hostPath:',
    '            path: /var/log',
    '',
  ].join('\n'),
  changes: [
    {
      path: 'spec.template.spec.containers[checkout].securityContext.privileged',
      before: null,
      after: 'true',
      others: [],
    },
    {
      path: 'spec.template.spec.volumes[node-logs].hostPath.path',
      before: null,
      after: '/var/log',
      others: [],
    },
  ],
  changesTotal: 2,
  risks: [{ code: 'privileged', container: 'checkout' }, { code: 'host_path' }],
};
