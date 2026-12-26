import type { PageColumns } from '@globalart/keel/meta';

export const CLUSTER = 'production';

export const CLUSTER_OPTIONS = {
  data: [
    { value: CLUSTER, label: 'production' },
    { value: 'staging', label: 'staging' },
  ],
  more: false,
};

export const NAMESPACE_OPTIONS = {
  data: [
    { value: 'billing-prod', label: 'billing-prod' },
    { value: 'data', label: 'data' },
    { value: 'monitoring', label: 'monitoring' },
    { value: 'shop-prod', label: 'shop-prod' },
  ],
  more: false,
};

export type NodeStatus = 'cordoned' | 'not_ready' | 'ready' | 'unknown';
export type NamespaceStatus = 'active' | 'terminating';
export type EventStatus = 'normal' | 'warning';
export type PodStatus =
  | 'crashing'
  | 'failed'
  | 'finished'
  | 'image'
  | 'not_ready'
  | 'out_of_memory'
  | 'running'
  | 'starting'
  | 'stopping'
  | 'unknown';
export type DeploymentStatus = 'failed' | 'progress' | 'ready' | 'stopped' | 'unknown';
export type Settled = 'not_ready' | 'ready' | 'unknown';
export type Ready = Settled | 'paused' | 'progressing';
export type ServicePods = 'none' | 'partial' | 'ready';

export interface NodeRow {
  id: string;
  object: string | null;
  name: string;
  status: NodeStatus;
  roles: string;
  version: string;
  address: string;
  cpu: string;
  memory: string;
  pods: number;
  createdAt: string;
}

export interface NamespaceRow {
  id: string;
  object: string | null;
  name: string;
  status: NamespaceStatus;
  workloads: number;
  createdAt: string;
}

export interface EventRow {
  id: string;
  status: EventStatus;
  reason: string;
  object: string;
  namespace: string;
  message: string;
  count: number;
  lastAt: string;
  target: string | null;
}

export interface PodRow {
  id: string;
  object: string | null;
  name: string;
  status: PodStatus;
  namespace: string;
  owner: string;
  node: string | null;
  restarts: number;
  cpu: string | null;
  memory: number | null;
  createdAt: string;
}

export interface DeploymentRow {
  id: string;
  name: string;
  status: DeploymentStatus;
  namespace: string;
  image: string;
  manager: string | null;
  changedAt: string;
}

export interface ConfigMapRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  keys: number;
  createdAt: string;
}

export interface SecretRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  type: string;
  keys: number;
  createdAt: string;
}

export interface ServiceRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  type: string;
  address: string | null;
  ports: string;
  pods: ServicePods;
  createdAt: string;
}

export interface GatewayRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  class: string;
  address: string | null;
  programmed: Settled;
  createdAt: string;
}

export interface HttpRouteRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  hostnames: string;
  createdAt: string;
}

export interface VolumeClaimRow {
  id: string;
  object: string | null;
  name: string;
  status: string;
  namespace: string;
  volume: string | null;
  capacity: string | null;
  accessModes: string;
  class: string | null;
  createdAt: string;
}

export interface StorageClassRow {
  id: string;
  object: string | null;
  name: string;
  provisioner: string;
  reclaimPolicy: string;
  bindingMode: string;
  expansion: boolean;
  createdAt: string;
}

export interface KustomizationRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  ready: Ready;
  message: string;
  createdAt: string;
}

export interface RoleBindingRow {
  id: string;
  object: string | null;
  name: string;
  namespace: string;
  role: string;
  createdAt: string;
}

export const NODES: NodeRow[] = [
  {
    id: 'node-eu-1',
    object: 'production/node//eu-1',
    name: 'eu-1',
    status: 'ready',
    roles: 'control-plane',
    version: 'v1.33.2',
    address: '10.20.0.11',
    cpu: '1410 / 4000 m',
    memory: '6.2 / 15.6 Gi',
    pods: 28,
    createdAt: '2026-10-02T08:11:00Z',
  },
  {
    id: 'node-eu-2',
    object: 'production/node//eu-2',
    name: 'eu-2',
    status: 'ready',
    roles: 'worker',
    version: 'v1.33.2',
    address: '10.20.0.12',
    cpu: '2630 / 4000 m',
    memory: '11.8 / 15.6 Gi',
    pods: 41,
    createdAt: '2026-10-02T08:14:00Z',
  },
  {
    id: 'node-eu-4',
    object: 'production/node//eu-4',
    name: 'eu-4',
    status: 'cordoned',
    roles: 'worker',
    version: 'v1.33.2',
    address: '10.20.0.14',
    cpu: '380 / 4000 m',
    memory: '3.1 / 15.6 Gi',
    pods: 9,
    createdAt: '2026-10-02T08:20:00Z',
  },
  {
    id: 'node-eu-3',
    object: 'production/node//eu-3',
    name: 'eu-3',
    status: 'not_ready',
    roles: 'worker',
    version: 'v1.32.6',
    address: '10.20.0.13',
    cpu: '0 / 4000 m',
    memory: '0.0 / 15.6 Gi',
    pods: 0,
    createdAt: '2026-10-02T08:17:00Z',
  },
];

export const NAMESPACES: NamespaceRow[] = [
  {
    id: 'ns-kube-system',
    object: 'production/namespace//kube-system',
    name: 'kube-system',
    status: 'active',
    workloads: 14,
    createdAt: '2026-09-28T10:00:00Z',
  },
  {
    id: 'ns-flux-system',
    object: 'production/namespace//flux-system',
    name: 'flux-system',
    status: 'active',
    workloads: 9,
    createdAt: '2026-09-28T10:02:00Z',
  },
  {
    id: 'ns-cert-manager',
    object: 'production/namespace//cert-manager',
    name: 'cert-manager',
    status: 'active',
    workloads: 3,
    createdAt: '2026-09-28T10:05:00Z',
  },
  {
    id: 'ns-shop-prod',
    object: 'production/namespace//shop-prod',
    name: 'shop-prod',
    status: 'active',
    workloads: 23,
    createdAt: '2026-09-29T12:30:00Z',
  },
  {
    id: 'ns-ingress',
    object: 'production/namespace//ingress',
    name: 'ingress',
    status: 'active',
    workloads: 4,
    createdAt: '2026-09-28T10:07:00Z',
  },
  {
    id: 'ns-billing-prod',
    object: 'production/namespace//billing-prod',
    name: 'billing-prod',
    status: 'terminating',
    workloads: 0,
    createdAt: '2026-10-11T09:00:00Z',
  },
  {
    id: 'ns-data',
    object: 'production/namespace//data',
    name: 'data',
    status: 'active',
    workloads: 12,
    createdAt: '2026-10-04T14:20:00Z',
  },
  {
    id: 'ns-monitoring',
    object: 'production/namespace//monitoring',
    name: 'monitoring',
    status: 'active',
    workloads: 17,
    createdAt: '2026-09-28T10:10:00Z',
  },
];

export const EVENTS: EventRow[] = [
  {
    id: 'event-1',
    status: 'warning',
    reason: 'BackOff',
    object: 'Pod checkout-7d9f8c-x2k4p',
    namespace: 'shop-prod',
    message: 'Back-off restarting failed container checkout',
    count: 14,
    lastAt: '2026-12-26T09:41:00Z',
    target: 'production/pod/shop-prod/checkout-7d9f8c-x2k4p',
  },
  {
    id: 'event-2',
    status: 'normal',
    reason: 'Pulled',
    object: 'Pod checkout-7d9f8c-b8mqz',
    namespace: 'shop-prod',
    message: 'Container image already present on machine',
    count: 1,
    lastAt: '2026-12-26T09:30:00Z',
    target: 'production/pod/shop-prod/checkout-7d9f8c-b8mqz',
  },
  {
    id: 'event-3',
    status: 'warning',
    reason: 'FailedScheduling',
    object: 'Pod reports-5c4b7f-9hxd2',
    namespace: 'data',
    message: '0/4 nodes are available: 1 node is cordoned, 1 node is not ready',
    count: 3,
    lastAt: '2026-12-26T08:55:00Z',
    target: 'production/pod/data/reports-5c4b7f-9hxd2',
  },
  {
    id: 'event-4',
    status: 'normal',
    reason: 'Scheduled',
    object: 'Pod metrics-agent-q7w2e',
    namespace: 'monitoring',
    message: 'Successfully assigned monitoring/metrics-agent-q7w2e to eu-3',
    count: 1,
    lastAt: '2026-12-25T22:10:00Z',
    target: 'production/pod/monitoring/metrics-agent-q7w2e',
  },
  {
    id: 'event-5',
    status: 'warning',
    reason: 'OOMKilling',
    object: 'Pod billing-worker-6b5d9-44kqp',
    namespace: 'billing-prod',
    message: 'Memory cgroup out of memory: Killed process worker',
    count: 2,
    lastAt: '2026-12-26T07:12:00Z',
    target: 'production/pod/billing-prod/billing-worker-6b5d9-44kqp',
  },
  {
    id: 'event-6',
    status: 'normal',
    reason: 'ScalingReplicaSet',
    object: 'Deployment checkout',
    namespace: 'shop-prod',
    message: 'Scaled up replica set checkout-7d9f8c to 3',
    count: 1,
    lastAt: '2026-12-26T06:45:00Z',
    target: 'production/deployment/shop-prod/checkout',
  },
  {
    id: 'event-7',
    status: 'warning',
    reason: 'Unhealthy',
    object: 'Pod grafana-6f8d7c-lm4vz',
    namespace: 'monitoring',
    message: 'Readiness probe failed: HTTP probe failed with statuscode: 503',
    count: 5,
    lastAt: '2026-12-26T05:30:00Z',
    target: 'production/pod/monitoring/grafana-6f8d7c-lm4vz',
  },
  {
    id: 'event-8',
    status: 'normal',
    reason: 'Created',
    object: 'Service checkout',
    namespace: 'shop-prod',
    message: 'Created service checkout',
    count: 1,
    lastAt: '2026-12-24T18:02:00Z',
    target: 'production/service/shop-prod/checkout',
  },
  {
    id: 'event-9',
    status: 'normal',
    reason: 'Synced',
    object: 'Kustomization apps',
    namespace: 'flux-system',
    message: 'Applied revision: main@sha1:3f9c2a1',
    count: 1,
    lastAt: '2026-12-26T04:00:00Z',
    target: 'production/kustomization/flux-system/apps',
  },
];

export const PODS: PodRow[] = [
  {
    id: 'pod-checkout-x2k4p',
    object: 'production/pod/shop-prod/checkout-7d9f8c-x2k4p',
    name: 'checkout-7d9f8c-x2k4p',
    status: 'running',
    namespace: 'shop-prod',
    owner: 'ReplicaSet checkout-7d9f8c',
    node: 'eu-1',
    restarts: 0,
    cpu: '120 m',
    memory: 268435456,
    createdAt: '2026-12-20T07:12:00Z',
  },
  {
    id: 'pod-checkout-b8mqz',
    object: 'production/pod/shop-prod/checkout-7d9f8c-b8mqz',
    name: 'checkout-7d9f8c-b8mqz',
    status: 'crashing',
    namespace: 'shop-prod',
    owner: 'ReplicaSet checkout-7d9f8c',
    node: 'eu-2',
    restarts: 14,
    cpu: '4 m',
    memory: 83886080,
    createdAt: '2026-12-20T07:12:00Z',
  },
  {
    id: 'pod-billing-worker-44kqp',
    object: 'production/pod/billing-prod/billing-worker-6b5d9-44kqp',
    name: 'billing-worker-6b5d9-44kqp',
    status: 'out_of_memory',
    namespace: 'billing-prod',
    owner: 'ReplicaSet billing-worker-6b5d9',
    node: 'eu-2',
    restarts: 3,
    cpu: '310 m',
    memory: 1073741824,
    createdAt: '2026-12-18T15:40:00Z',
  },
  {
    id: 'pod-reports-9hxd2',
    object: 'production/pod/data/reports-5c4b7f-9hxd2',
    name: 'reports-5c4b7f-9hxd2',
    status: 'starting',
    namespace: 'data',
    owner: 'ReplicaSet reports-5c4b7f',
    node: null,
    restarts: 0,
    cpu: null,
    memory: null,
    createdAt: '2026-12-26T08:55:00Z',
  },
  {
    id: 'pod-metrics-agent-q7w2e',
    object: 'production/pod/monitoring/metrics-agent-q7w2e',
    name: 'metrics-agent-q7w2e',
    status: 'running',
    namespace: 'monitoring',
    owner: 'DaemonSet metrics-agent',
    node: 'eu-3',
    restarts: 0,
    cpu: '45 m',
    memory: 134217728,
    createdAt: '2026-10-02T08:30:00Z',
  },
  {
    id: 'pod-grafana-lm4vz',
    object: 'production/pod/monitoring/grafana-6f8d7c-lm4vz',
    name: 'grafana-6f8d7c-lm4vz',
    status: 'not_ready',
    namespace: 'monitoring',
    owner: 'ReplicaSet grafana-6f8d7c',
    node: 'eu-1',
    restarts: 2,
    cpu: '18 m',
    memory: 201326592,
    createdAt: '2026-11-14T11:05:00Z',
  },
  {
    id: 'pod-migrate-jq8tn',
    object: 'production/pod/shop-prod/migrate-schema-jq8tn',
    name: 'migrate-schema-jq8tn',
    status: 'finished',
    namespace: 'shop-prod',
    owner: 'Job migrate-schema',
    node: 'eu-4',
    restarts: 0,
    cpu: '0 m',
    memory: 52428800,
    createdAt: '2026-12-24T03:00:00Z',
  },
  {
    id: 'pod-ingest-p3vrk',
    object: 'production/pod/data/ingest-api-64c9d-p3vrk',
    name: 'ingest-api-64c9d-p3vrk',
    status: 'image',
    namespace: 'data',
    owner: 'ReplicaSet ingest-api-64c9d',
    node: null,
    restarts: 0,
    cpu: null,
    memory: null,
    createdAt: '2026-12-26T06:20:00Z',
  },
];

export const DEPLOYMENTS: DeploymentRow[] = [
  {
    id: 'deploy-checkout',
    name: 'checkout',
    status: 'ready',
    namespace: 'shop-prod',
    image: '…/shop/checkout:3.8.1',
    manager: 'Flux',
    changedAt: '2026-12-19T16:20:00Z',
  },
  {
    id: 'deploy-billing-worker',
    name: 'billing-worker',
    status: 'progress',
    namespace: 'billing-prod',
    image: '…/billing/worker:2.4.0',
    manager: 'Flux',
    changedAt: '2026-12-26T06:40:00Z',
  },
  {
    id: 'deploy-grafana',
    name: 'grafana',
    status: 'stopped',
    namespace: 'monitoring',
    image: '…/ops/grafana:11.2.0',
    manager: 'Argo',
    changedAt: '2026-11-30T10:00:00Z',
  },
  {
    id: 'deploy-reports',
    name: 'reports',
    status: 'failed',
    namespace: 'data',
    image: '…/data/reports:0.9.2',
    manager: null,
    changedAt: '2026-12-24T11:05:00Z',
  },
  {
    id: 'deploy-cart',
    name: 'cart',
    status: 'ready',
    namespace: 'shop-prod',
    image: '…/shop/cart:5.1.0',
    manager: 'Flux',
    changedAt: '2026-12-10T09:15:00Z',
  },
  {
    id: 'deploy-ingest-api',
    name: 'ingest-api',
    status: 'unknown',
    namespace: 'data',
    image: '…/data/ingest-api:1.7.3',
    manager: null,
    changedAt: '2026-12-26T06:20:00Z',
  },
  {
    id: 'deploy-cert-issuer',
    name: 'cert-issuer',
    status: 'ready',
    namespace: 'cert-manager',
    image: '…/ops/cert-issuer:0.4.1',
    manager: 'Flux',
    changedAt: '2026-09-28T10:06:00Z',
  },
  {
    id: 'deploy-invoice',
    name: 'invoice',
    status: 'ready',
    namespace: 'billing-prod',
    image: '…/billing/invoice:4.0.2',
    manager: 'Argo',
    changedAt: '2026-12-01T13:45:00Z',
  },
];

export const CONFIG_MAPS: ConfigMapRow[] = [
  {
    id: 'cm-checkout-config',
    object: 'production/config_map/shop-prod/checkout-config',
    name: 'checkout-config',
    namespace: 'shop-prod',
    keys: 6,
    createdAt: '2026-12-10T09:10:00Z',
  },
  {
    id: 'cm-reports-queries',
    object: 'production/config_map/data/reports-queries',
    name: 'reports-queries',
    namespace: 'data',
    keys: 2,
    createdAt: '2026-10-04T14:25:00Z',
  },
  {
    id: 'cm-kube-root',
    object: 'production/config_map/kube-system/kube-root-ca.crt',
    name: 'kube-root-ca.crt',
    namespace: 'kube-system',
    keys: 1,
    createdAt: '2026-09-28T10:00:00Z',
  },
  {
    id: 'cm-invoice-template',
    object: 'production/config_map/billing-prod/invoice-template',
    name: 'invoice-template',
    namespace: 'billing-prod',
    keys: 3,
    createdAt: '2026-12-01T13:40:00Z',
  },
  {
    id: 'cm-grafana-dashboards',
    object: 'production/config_map/monitoring/grafana-dashboards',
    name: 'grafana-dashboards',
    namespace: 'monitoring',
    keys: 11,
    createdAt: '2026-11-14T11:00:00Z',
  },
  {
    id: 'cm-flux-sources',
    object: 'production/config_map/flux-system/flux-sources',
    name: 'flux-sources',
    namespace: 'flux-system',
    keys: 4,
    createdAt: '2026-09-28T10:03:00Z',
  },
  {
    id: 'cm-cart-features',
    object: 'production/config_map/shop-prod/cart-features',
    name: 'cart-features',
    namespace: 'shop-prod',
    keys: 1,
    createdAt: '2026-12-02T08:00:00Z',
  },
  {
    id: 'cm-ingest-schema',
    object: 'production/config_map/data/ingest-schema',
    name: 'ingest-schema',
    namespace: 'data',
    keys: 2,
    createdAt: '2026-11-20T17:30:00Z',
  },
];

export const SECRETS: SecretRow[] = [
  {
    id: 'secret-checkout-tls',
    object: 'production/secret/shop-prod/checkout-tls',
    name: 'checkout-tls',
    namespace: 'shop-prod',
    type: 'kubernetes.io/tls',
    keys: 2,
    createdAt: '2026-12-10T09:12:00Z',
  },
  {
    id: 'secret-billing-db',
    object: 'production/secret/billing-prod/billing-db',
    name: 'billing-db',
    namespace: 'billing-prod',
    type: 'Opaque',
    keys: 4,
    createdAt: '2026-10-11T09:05:00Z',
  },
  {
    id: 'secret-registry-pull',
    object: 'production/secret/shop-prod/registry-pull',
    name: 'registry-pull',
    namespace: 'shop-prod',
    type: 'kubernetes.io/dockerconfigjson',
    keys: 1,
    createdAt: '2026-09-29T12:35:00Z',
  },
  {
    id: 'secret-reports-token',
    object: 'production/secret/data/reports-token',
    name: 'reports-token',
    namespace: 'data',
    type: 'Opaque',
    keys: 1,
    createdAt: '2026-10-04T14:30:00Z',
  },
  {
    id: 'secret-grafana-admin',
    object: 'production/secret/monitoring/grafana-admin',
    name: 'grafana-admin',
    namespace: 'monitoring',
    type: 'Opaque',
    keys: 2,
    createdAt: '2026-09-28T10:11:00Z',
  },
  {
    id: 'secret-wildcard-tls',
    object: 'production/secret/ingress/wildcard-tls',
    name: 'wildcard-tls',
    namespace: 'ingress',
    type: 'kubernetes.io/tls',
    keys: 2,
    createdAt: '2026-11-05T06:00:00Z',
  },
  {
    id: 'secret-flux-git',
    object: 'production/secret/flux-system/flux-git',
    name: 'flux-git',
    namespace: 'flux-system',
    type: 'Opaque',
    keys: 3,
    createdAt: '2026-09-28T10:04:00Z',
  },
  {
    id: 'secret-cart-cache',
    object: 'production/secret/shop-prod/cart-cache',
    name: 'cart-cache',
    namespace: 'shop-prod',
    type: 'Opaque',
    keys: 1,
    createdAt: '2026-12-02T08:05:00Z',
  },
];

export const SERVICES: ServiceRow[] = [
  {
    id: 'svc-checkout',
    object: 'production/service/shop-prod/checkout',
    name: 'checkout',
    namespace: 'shop-prod',
    type: 'ClusterIP',
    address: '10.96.14.7',
    ports: '80/TCP → 8080',
    pods: 'ready',
    createdAt: '2026-12-10T09:14:00Z',
  },
  {
    id: 'svc-billing-worker',
    object: 'production/service/billing-prod/billing-worker',
    name: 'billing-worker',
    namespace: 'billing-prod',
    type: 'ClusterIP',
    address: '10.96.22.3',
    ports: '9090/TCP',
    pods: 'partial',
    createdAt: '2026-12-01T13:50:00Z',
  },
  {
    id: 'svc-ingress-nginx',
    object: 'production/service/ingress/ingress-nginx',
    name: 'ingress-nginx',
    namespace: 'ingress',
    type: 'LoadBalancer',
    address: '198.51.100.20',
    ports: '443/TCP → 8443',
    pods: 'ready',
    createdAt: '2026-09-28T10:08:00Z',
  },
  {
    id: 'svc-reports',
    object: 'production/service/data/reports',
    name: 'reports',
    namespace: 'data',
    type: 'ClusterIP',
    address: '10.96.31.9',
    ports: '8080/TCP',
    pods: 'none',
    createdAt: '2026-10-04T14:35:00Z',
  },
  {
    id: 'svc-grafana',
    object: 'production/service/monitoring/grafana',
    name: 'grafana',
    namespace: 'monitoring',
    type: 'NodePort',
    address: '10.96.40.12',
    ports: '3000/TCP → 3000, 30300/TCP',
    pods: 'partial',
    createdAt: '2026-11-14T11:02:00Z',
  },
  {
    id: 'svc-external-db',
    object: 'production/service/billing-prod/external-db',
    name: 'external-db',
    namespace: 'billing-prod',
    type: 'ExternalName',
    address: null,
    ports: '5432/TCP',
    pods: 'none',
    createdAt: '2026-10-11T09:10:00Z',
  },
  {
    id: 'svc-cart',
    object: 'production/service/shop-prod/cart',
    name: 'cart',
    namespace: 'shop-prod',
    type: 'ClusterIP',
    address: '10.96.14.21',
    ports: '80/TCP → 8080',
    pods: 'ready',
    createdAt: '2026-12-02T08:10:00Z',
  },
  {
    id: 'svc-kube-dns',
    object: 'production/service/kube-system/kube-dns',
    name: 'kube-dns',
    namespace: 'kube-system',
    type: 'ClusterIP',
    address: '10.96.0.10',
    ports: '53/UDP, 53/TCP',
    pods: 'ready',
    createdAt: '2026-09-28T10:00:30Z',
  },
];

export const GATEWAYS: GatewayRow[] = [
  {
    id: 'gw-public',
    object: 'production/gateway/ingress/public',
    name: 'public',
    namespace: 'ingress',
    class: 'envoy',
    address: '203.0.113.10',
    programmed: 'ready',
    createdAt: '2026-11-05T06:10:00Z',
  },
  {
    id: 'gw-internal',
    object: 'production/gateway/ingress/internal',
    name: 'internal',
    namespace: 'ingress',
    class: 'envoy',
    address: '10.20.0.50',
    programmed: 'ready',
    createdAt: '2026-11-05T06:12:00Z',
  },
  {
    id: 'gw-partners',
    object: 'production/gateway/ingress/partners',
    name: 'partners',
    namespace: 'ingress',
    class: 'envoy',
    address: null,
    programmed: 'not_ready',
    createdAt: '2026-12-22T10:00:00Z',
  },
  {
    id: 'gw-billing',
    object: 'production/gateway/billing-prod/billing',
    name: 'billing',
    namespace: 'billing-prod',
    class: 'envoy',
    address: '198.51.100.31',
    programmed: 'ready',
    createdAt: '2026-12-01T13:55:00Z',
  },
  {
    id: 'gw-data-api',
    object: 'production/gateway/data/data-api',
    name: 'data-api',
    namespace: 'data',
    class: 'envoy',
    address: '10.20.0.61',
    programmed: 'ready',
    createdAt: '2026-10-04T14:40:00Z',
  },
  {
    id: 'gw-grafana',
    object: 'production/gateway/monitoring/grafana',
    name: 'grafana',
    namespace: 'monitoring',
    class: 'envoy',
    address: '10.20.0.70',
    programmed: 'ready',
    createdAt: '2026-11-14T11:08:00Z',
  },
  {
    id: 'gw-shop-preview',
    object: 'production/gateway/shop-prod/shop-preview',
    name: 'shop-preview',
    namespace: 'shop-prod',
    class: 'nginx',
    address: '203.0.113.44',
    programmed: 'not_ready',
    createdAt: '2026-12-15T09:00:00Z',
  },
  {
    id: 'gw-cert-solver',
    object: 'production/gateway/cert-manager/cert-solver',
    name: 'cert-solver',
    namespace: 'cert-manager',
    class: 'envoy',
    address: null,
    programmed: 'unknown',
    createdAt: '2026-12-20T12:00:00Z',
  },
];

export const HTTP_ROUTES: HttpRouteRow[] = [
  {
    id: 'route-checkout',
    object: 'production/http_route/shop-prod/checkout',
    name: 'checkout',
    namespace: 'shop-prod',
    hostnames: 'shop.example.com, www.shop.example.com',
    createdAt: '2026-12-10T09:20:00Z',
  },
  {
    id: 'route-cart',
    object: 'production/http_route/shop-prod/cart',
    name: 'cart',
    namespace: 'shop-prod',
    hostnames: 'cart.example.com',
    createdAt: '2026-12-02T08:20:00Z',
  },
  {
    id: 'route-invoice',
    object: 'production/http_route/billing-prod/invoice',
    name: 'invoice',
    namespace: 'billing-prod',
    hostnames: 'invoice.example.com',
    createdAt: '2026-12-01T14:00:00Z',
  },
  {
    id: 'route-grafana',
    object: 'production/http_route/monitoring/grafana',
    name: 'grafana',
    namespace: 'monitoring',
    hostnames: 'grafana.example.com',
    createdAt: '2026-11-14T11:10:00Z',
  },
  {
    id: 'route-reports',
    object: 'production/http_route/data/reports',
    name: 'reports',
    namespace: 'data',
    hostnames: '',
    createdAt: '2026-10-04T14:45:00Z',
  },
  {
    id: 'route-billing-api',
    object: 'production/http_route/billing-prod/billing-api',
    name: 'billing-api',
    namespace: 'billing-prod',
    hostnames: 'billing-api.example.com',
    createdAt: '2026-12-01T14:05:00Z',
  },
  {
    id: 'route-ingest',
    object: 'production/http_route/data/ingest',
    name: 'ingest',
    namespace: 'data',
    hostnames: 'ingest.example.com, ingest-eu.example.com',
    createdAt: '2026-11-20T17:40:00Z',
  },
  {
    id: 'route-status',
    object: 'production/http_route/ingress/status',
    name: 'status',
    namespace: 'ingress',
    hostnames: 'status.example.com',
    createdAt: '2026-09-28T10:09:00Z',
  },
];

export const VOLUME_CLAIMS: VolumeClaimRow[] = [
  {
    id: 'pvc-data-reports',
    object: 'production/volume_claim/data/reports-data',
    name: 'reports-data',
    status: 'Bound',
    namespace: 'data',
    volume: 'pvc-7c1e2f40',
    capacity: '50Gi',
    accessModes: 'ReadWriteOnce',
    class: 'fast-ssd',
    createdAt: '2026-10-04T14:50:00Z',
  },
  {
    id: 'pvc-prometheus',
    object: 'production/volume_claim/monitoring/prometheus-data',
    name: 'prometheus-data',
    status: 'Bound',
    namespace: 'monitoring',
    volume: 'pvc-19a3b8d2',
    capacity: '200Gi',
    accessModes: 'ReadWriteOnce',
    class: 'local-path',
    createdAt: '2026-09-28T10:12:00Z',
  },
  {
    id: 'pvc-billing-db',
    object: 'production/volume_claim/billing-prod/billing-db-0',
    name: 'billing-db-0',
    status: 'Bound',
    namespace: 'billing-prod',
    volume: 'pvc-4e8d0a71',
    capacity: '100Gi',
    accessModes: 'ReadWriteOnce',
    class: 'fast-ssd',
    createdAt: '2026-10-11T09:20:00Z',
  },
  {
    id: 'pvc-ingest-buffer',
    object: 'production/volume_claim/data/ingest-buffer',
    name: 'ingest-buffer',
    status: 'Pending',
    namespace: 'data',
    volume: null,
    capacity: '20Gi',
    accessModes: 'ReadWriteMany',
    class: 'shared-nfs',
    createdAt: '2026-12-26T06:25:00Z',
  },
  {
    id: 'pvc-grafana',
    object: 'production/volume_claim/monitoring/grafana-storage',
    name: 'grafana-storage',
    status: 'Bound',
    namespace: 'monitoring',
    volume: 'pvc-5b92c6e0',
    capacity: '10Gi',
    accessModes: 'ReadWriteOnce',
    class: 'local-path',
    createdAt: '2026-11-14T11:00:00Z',
  },
  {
    id: 'pvc-shop-uploads',
    object: 'production/volume_claim/shop-prod/uploads',
    name: 'uploads',
    status: 'Bound',
    namespace: 'shop-prod',
    volume: 'pvc-d0e4f9a3',
    capacity: '30Gi',
    accessModes: 'ReadWriteMany',
    class: 'shared-nfs',
    createdAt: '2026-09-29T12:40:00Z',
  },
  {
    id: 'pvc-old-logs',
    object: 'production/volume_claim/monitoring/old-logs',
    name: 'old-logs',
    status: 'Lost',
    namespace: 'monitoring',
    volume: 'pvc-88f0c1b5',
    capacity: null,
    accessModes: 'ReadWriteOnce',
    class: null,
    createdAt: '2026-06-03T08:00:00Z',
  },
  {
    id: 'pvc-cart-cache',
    object: 'production/volume_claim/shop-prod/cart-cache',
    name: 'cart-cache',
    status: 'Bound',
    namespace: 'shop-prod',
    volume: 'pvc-62a7d3e8',
    capacity: '5Gi',
    accessModes: 'ReadWriteOnce',
    class: 'fast-ssd',
    createdAt: '2026-12-02T08:30:00Z',
  },
];

export const STORAGE_CLASSES: StorageClassRow[] = [
  {
    id: 'sc-fast-ssd',
    object: 'production/storage_class//fast-ssd',
    name: 'fast-ssd',
    provisioner: 'csi.example.com',
    reclaimPolicy: 'Delete',
    bindingMode: 'WaitForFirstConsumer',
    expansion: true,
    createdAt: '2026-09-28T10:00:00Z',
  },
  {
    id: 'sc-local-path',
    object: 'production/storage_class//local-path',
    name: 'local-path',
    provisioner: 'rancher.io/local-path',
    reclaimPolicy: 'Delete',
    bindingMode: 'WaitForFirstConsumer',
    expansion: false,
    createdAt: '2026-09-28T10:00:10Z',
  },
  {
    id: 'sc-shared-nfs',
    object: 'production/storage_class//shared-nfs',
    name: 'shared-nfs',
    provisioner: 'nfs.csi.example.com',
    reclaimPolicy: 'Retain',
    bindingMode: 'Immediate',
    expansion: true,
    createdAt: '2026-10-15T12:00:00Z',
  },
  {
    id: 'sc-archive',
    object: 'production/storage_class//archive',
    name: 'archive',
    provisioner: 'csi.example.com',
    reclaimPolicy: 'Retain',
    bindingMode: 'Immediate',
    expansion: false,
    createdAt: '2026-11-01T09:00:00Z',
  },
  {
    id: 'sc-standard',
    object: 'production/storage_class//standard',
    name: 'standard',
    provisioner: 'rancher.io/local-path',
    reclaimPolicy: 'Delete',
    bindingMode: 'Immediate',
    expansion: false,
    createdAt: '2026-09-28T10:00:20Z',
  },
  {
    id: 'sc-bulk',
    object: 'production/storage_class//bulk-hdd',
    name: 'bulk-hdd',
    provisioner: 'csi.example.com',
    reclaimPolicy: 'Delete',
    bindingMode: 'WaitForFirstConsumer',
    expansion: true,
    createdAt: '2026-12-05T11:30:00Z',
  },
  {
    id: 'sc-backup',
    object: 'production/storage_class//backup',
    name: 'backup',
    provisioner: 'backup.csi.example.com',
    reclaimPolicy: 'Retain',
    bindingMode: 'Immediate',
    expansion: false,
    createdAt: '2026-10-20T16:00:00Z',
  },
  {
    id: 'sc-fast-legacy',
    object: 'production/storage_class//fast-legacy',
    name: 'fast-legacy',
    provisioner: 'csi.example.com',
    reclaimPolicy: 'Delete',
    bindingMode: 'Immediate',
    expansion: false,
    createdAt: '2026-03-14T10:00:00Z',
  },
];

export const KUSTOMIZATIONS: KustomizationRow[] = [
  {
    id: 'ks-apps',
    object: 'production/kustomization/flux-system/apps',
    name: 'apps',
    namespace: 'flux-system',
    ready: 'ready',
    message: 'Applied revision: main@sha1:3f9c2a1',
    createdAt: '2026-09-28T10:02:30Z',
  },
  {
    id: 'ks-infra',
    object: 'production/kustomization/flux-system/infrastructure',
    name: 'infrastructure',
    namespace: 'flux-system',
    ready: 'ready',
    message: 'Applied revision: main@sha1:3f9c2a1',
    createdAt: '2026-09-28T10:02:00Z',
  },
  {
    id: 'ks-shop',
    object: 'production/kustomization/flux-system/shop',
    name: 'shop',
    namespace: 'flux-system',
    ready: 'not_ready',
    message: 'Reconciliation failed: dependency infrastructure is not ready',
    createdAt: '2026-12-10T09:00:00Z',
  },
  {
    id: 'ks-billing',
    object: 'production/kustomization/flux-system/billing',
    name: 'billing',
    namespace: 'flux-system',
    ready: 'ready',
    message: 'Applied revision: main@sha1:9d1e4b7',
    createdAt: '2026-12-01T13:30:00Z',
  },
  {
    id: 'ks-monitoring',
    object: 'production/kustomization/flux-system/monitoring',
    name: 'monitoring',
    namespace: 'flux-system',
    ready: 'paused',
    message: 'Applied revision: main@sha1:c4a0f18',
    createdAt: '2026-11-14T10:55:00Z',
  },
  {
    id: 'ks-data',
    object: 'production/kustomization/flux-system/data',
    name: 'data',
    namespace: 'flux-system',
    ready: 'not_ready',
    message: 'Health check failed for Deployment reports',
    createdAt: '2026-10-04T14:10:00Z',
  },
  {
    id: 'ks-cert',
    object: 'production/kustomization/flux-system/certificates',
    name: 'certificates',
    namespace: 'flux-system',
    ready: 'progressing',
    message: 'Reconciliation in progress',
    createdAt: '2026-09-28T10:04:30Z',
  },
  {
    id: 'ks-ingress',
    object: 'production/kustomization/flux-system/ingress',
    name: 'ingress',
    namespace: 'flux-system',
    ready: 'ready',
    message: 'Applied revision: main@sha1:3f9c2a1',
    createdAt: '2026-09-28T10:06:30Z',
  },
];

export const ROLE_BINDINGS: RoleBindingRow[] = [
  {
    id: 'rb-shop-deployers',
    object: 'production/role_binding/shop-prod/shop-deployers',
    name: 'shop-deployers',
    namespace: 'shop-prod',
    role: 'ClusterRole/edit',
    createdAt: '2026-09-29T12:45:00Z',
  },
  {
    id: 'rb-billing-viewers',
    object: 'production/role_binding/billing-prod/billing-viewers',
    name: 'billing-viewers',
    namespace: 'billing-prod',
    role: 'ClusterRole/view',
    createdAt: '2026-10-11T09:30:00Z',
  },
  {
    id: 'rb-data-admins',
    object: 'production/role_binding/data/data-admins',
    name: 'data-admins',
    namespace: 'data',
    role: 'Role/admin',
    createdAt: '2026-10-04T14:55:00Z',
  },
  {
    id: 'rb-monitoring-readers',
    object: 'production/role_binding/monitoring/monitoring-readers',
    name: 'monitoring-readers',
    namespace: 'monitoring',
    role: 'ClusterRole/view',
    createdAt: '2026-09-28T10:10:30Z',
  },
  {
    id: 'rb-flux-controller',
    object: 'production/role_binding/flux-system/flux-controller',
    name: 'flux-controller',
    namespace: 'flux-system',
    role: 'ClusterRole/cluster-admin',
    createdAt: '2026-09-28T10:02:10Z',
  },
  {
    id: 'rb-ingress-controller',
    object: 'production/role_binding/ingress/ingress-controller',
    name: 'ingress-controller',
    namespace: 'ingress',
    role: 'ClusterRole/ingress-nginx',
    createdAt: '2026-09-28T10:07:30Z',
  },
  {
    id: 'rb-cert-manager',
    object: 'production/role_binding/cert-manager/cert-manager',
    name: 'cert-manager',
    namespace: 'cert-manager',
    role: 'ClusterRole/cert-manager-controller',
    createdAt: '2026-09-28T10:05:30Z',
  },
  {
    id: 'rb-shop-cart',
    object: 'production/role_binding/shop-prod/cart-readers',
    name: 'cart-readers',
    namespace: 'shop-prod',
    role: 'Role/reader',
    createdAt: '2026-12-02T08:40:00Z',
  },
];

export type DefinitionScope = 'cluster' | 'namespaced';

export interface DefinitionRow {
  id: string;
  name: string;
  group: string;
  version: string;
  scope: DefinitionScope;
  createdAt: string;
  custom: string | null;
  section: string | null;
}

export const DEFINITIONS: DefinitionRow[] = [
  {
    id: 'def-certificate',
    name: 'Certificate',
    group: 'cert-manager.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-09-28T10:00:00Z',
    custom: 'certificates.cert-manager.io',
    section: null,
  },
  {
    id: 'def-cluster-issuer',
    name: 'ClusterIssuer',
    group: 'cert-manager.io',
    version: 'v1',
    scope: 'cluster',
    createdAt: '2026-09-28T10:00:00Z',
    custom: 'clusterissuers.cert-manager.io',
    section: null,
  },
  {
    id: 'def-issuer',
    name: 'Issuer',
    group: 'cert-manager.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-09-28T10:00:00Z',
    custom: 'issuers.cert-manager.io',
    section: null,
  },
  {
    id: 'def-challenge',
    name: 'Challenge',
    group: 'acme.cert-manager.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-09-28T10:00:00Z',
    custom: 'challenges.acme.cert-manager.io',
    section: null,
  },
  {
    id: 'def-backup',
    name: 'Backup',
    group: 'postgresql.cnpg.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-10-04T12:30:00Z',
    custom: 'backups.postgresql.cnpg.io',
    section: null,
  },
  {
    id: 'def-pg-cluster',
    name: 'Cluster',
    group: 'postgresql.cnpg.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-10-04T12:30:00Z',
    custom: 'clusters.postgresql.cnpg.io',
    section: null,
  },
  {
    id: 'def-service-monitor',
    name: 'ServiceMonitor',
    group: 'monitoring.coreos.com',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-10-15T09:00:00Z',
    custom: 'servicemonitors.monitoring.coreos.com',
    section: null,
  },
  {
    id: 'def-prometheus-rule',
    name: 'PrometheusRule',
    group: 'monitoring.coreos.com',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-10-15T09:00:00Z',
    custom: 'prometheusrules.monitoring.coreos.com',
    section: null,
  },
  {
    id: 'def-http-route',
    name: 'HTTPRoute',
    group: 'gateway.networking.k8s.io',
    version: 'v1',
    scope: 'namespaced',
    createdAt: '2026-11-03T08:00:00Z',
    custom: null,
    section: 'kube.http_route.list',
  },
];

export interface CertificateRow {
  id: string;
  object: string;
  name: string;
  namespace: string;
  createdAt: string;
  c0: string;
  c1: string;
  c2: string;
  c3: string;
}

export const CERTIFICATE_COLUMNS: PageColumns = {
  before: 'createdAt',
  items: [
    { key: 'c0', label: 'Ready', type: 'text', hidden: false },
    { key: 'c1', label: 'Secret', type: 'text', hidden: false },
    { key: 'c2', label: 'Issuer', type: 'text', hidden: true },
    { key: 'c3', label: 'Status', type: 'text', hidden: true },
  ],
};

export const CERTIFICATES: CertificateRow[] = [
  {
    id: 'production/certificates.cert-manager.io/shop-prod/checkout-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b301',
    object: 'production/certificates.cert-manager.io/shop-prod/checkout-tls',
    name: 'checkout-tls',
    namespace: 'shop-prod',
    createdAt: '2026-12-10T09:14:00Z',
    c0: 'True',
    c1: 'checkout-tls',
    c2: 'letsencrypt-prod',
    c3: 'Certificate is up to date and has not expired',
  },
  {
    id: 'production/certificates.cert-manager.io/shop-prod/cart-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b302',
    object: 'production/certificates.cert-manager.io/shop-prod/cart-tls',
    name: 'cart-tls',
    namespace: 'shop-prod',
    createdAt: '2026-12-02T08:20:00Z',
    c0: 'True',
    c1: 'cart-tls',
    c2: 'letsencrypt-prod',
    c3: 'Certificate is up to date and has not expired',
  },
  {
    id: 'production/certificates.cert-manager.io/billing-prod/invoice-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b303',
    object: 'production/certificates.cert-manager.io/billing-prod/invoice-tls',
    name: 'invoice-tls',
    namespace: 'billing-prod',
    createdAt: '2026-12-01T14:00:00Z',
    c0: 'False',
    c1: 'invoice-tls',
    c2: 'letsencrypt-prod',
    c3: 'Issuing certificate as Secret does not exist',
  },
  {
    id: 'production/certificates.cert-manager.io/monitoring/prometheus-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b304',
    object: 'production/certificates.cert-manager.io/monitoring/prometheus-tls',
    name: 'prometheus-tls',
    namespace: 'monitoring',
    createdAt: '2026-11-03T08:00:00Z',
    c0: 'True',
    c1: 'prometheus-tls',
    c2: 'internal-ca',
    c3: 'Certificate is up to date and has not expired',
  },
  {
    id: 'production/certificates.cert-manager.io/ingress/webhook-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b305',
    object: 'production/certificates.cert-manager.io/ingress/webhook-tls',
    name: 'webhook-tls',
    namespace: 'ingress',
    createdAt: '2026-09-28T10:05:00Z',
    c0: 'True',
    c1: 'webhook-tls',
    c2: 'selfsigned-root',
    c3: 'Certificate is up to date and has not expired',
  },
  {
    id: 'production/certificates.cert-manager.io/billing-prod/api-tls/6a1f0c2e-3b7d-4e19-8f52-0d9c71a4b306',
    object: 'production/certificates.cert-manager.io/billing-prod/api-tls',
    name: 'api-tls',
    namespace: 'billing-prod',
    createdAt: '2026-12-20T16:45:00Z',
    c0: 'False',
    c1: 'api-tls',
    c2: 'letsencrypt-prod',
    c3: 'Renewing certificate: waiting for DNS-01 challenge propagation',
  },
];
