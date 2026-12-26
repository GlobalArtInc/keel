import type { ConfirmPreview, Descriptor, LogLine } from '@globalart/keel/meta';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { WORKLOAD_GET } from '../workload/workload';
import type { WorkloadYaml, WorkloadYamlChecked } from '../workload/yaml';
import {
  KIND_REASON,
  OBJECT_DELETE,
  OBJECT_GET,
  OBJECT_YAML,
  POD_LOG,
  TERMINAL_OFF_REASON,
  type Fact,
  type ObjectPage,
  type Offer,
  type Refusal,
} from './object';

const CLUSTER = { id: '01900000-0000-7000-8000-000000000084', name: 'production' };

const OPEN: Offer = { allowed: true, reason: null };

function closed(reason: string): Offer {
  return { allowed: false, reason };
}

function addressOf(kind: string, namespace: string, name: string): string {
  return `${CLUSTER.id}/${kind}/${namespace}/${name}`;
}

function objectPage(
  of: string,
  kind: string,
  name: string,
  change: Partial<ObjectPage> = {},
): ObjectPage {
  const object = addressOf(of, 'shop', name);
  return {
    id: `${object}/uid-${name}`,
    object,
    cluster: CLUSTER,
    kind,
    name,
    namespace: 'shop',
    createdAt: '2026-12-22T10:00:00Z',
    refusal: null,
    status: null,
    phase: null,
    restarts: null,
    readiness: null,
    managed: null,
    owner: null,
    facts: [],
    containers: [],
    ports: [],
    pods: [],
    keys: [],
    rules: [],
    tls: [],
    conditions: [],
    labels: [],
    events: [],
    eventsTotal: 0,
    denied: [],
    unread: [],
    leftOut: [],
    actions: { yaml: OPEN, edit: OPEN, delete: OPEN, logs: closed(KIND_REASON) },
    ...change,
  };
}

export const POD = objectPage('pod', 'Pod', 'checkout-6d9f7c-p7d5s', {
  status: {
    key: 'crashing',
    tone: 'danger',
    text: null,
    code: 'CrashLoopBackOff',
    word: 'kube.pod.status.crashing',
    count: null,
  },
  phase: 'Running',
  restarts: 6,
  readiness: { ready: 1, total: 2 },
  managed: { by: 'flux', name: 'apps', namespace: 'flux-system' },
  owner: {
    kind: 'Deployment',
    name: 'checkout',
    open: { screen: WORKLOAD_GET, params: { id: 'wl_1' } },
  },
  facts: [
    {
      key: 'kube.object.fact.node',
      value: 'eu-3',
      mono: false,
      open: {
        screen: OBJECT_GET,
        params: { id: `${CLUSTER.id}/node//eu-3`, cluster: CLUSTER.id },
      },
    },
    { key: 'kube.object.fact.pod_address', value: '10.42.1.17', mono: true, open: null },
    {
      key: 'kube.object.fact.service_account',
      value: 'checkout',
      mono: false,
      open: {
        screen: OBJECT_GET,
        params: { id: addressOf('service_account', 'shop', 'checkout'), cluster: CLUSTER.id },
      },
    },
    { key: 'kube.object.fact.quality', value: 'Burstable', mono: false, open: null },
  ],
  containers: [
    {
      name: 'migrate',
      image: 'registry.example.com/shop/checkout:3.8.1',
      ready: true,
      restarts: 0,
      status: 'ended',
      reason: 'Completed',
      state: { word: 'kube.pod.status.finished', tone: 'neutral' },
      lastEnd: null,
      init: true,
      cpuRequest: null,
      memoryRequest: null,
      memoryLimit: null,
      ports: [],
    },
    {
      name: 'checkout',
      image: 'registry.example.com/shop/checkout:3.8.1',
      ready: false,
      restarts: 6,
      status: 'waiting',
      reason: 'CrashLoopBackOff',
      state: { word: 'kube.object.view.container.startsAgain', tone: 'danger' },
      lastEnd: {
        reason: 'OOMKilled',
        word: 'kube.pod.status.out_of_memory',
        code: 137,
        at: '2026-12-25T17:36:00Z',
      },
      init: false,
      cpuRequest: 0.1,
      memoryRequest: 268435456,
      memoryLimit: 536870912,
      ports: [],
    },
    {
      name: 'proxy',
      image: 'registry.example.com/shop/proxy:1.4',
      ready: true,
      restarts: 0,
      status: 'running',
      reason: null,
      state: { word: 'kube.pod.status.running', tone: 'success' },
      lastEnd: null,
      init: false,
      cpuRequest: 0.05,
      memoryRequest: null,
      memoryLimit: null,
      ports: [],
    },
  ],
  conditions: [
    {
      type: 'Ready',
      status: 'False',
      reason: 'ContainersNotReady',
      message: 'containers with unready status: [checkout]',
      changedAt: '2026-12-25T17:36:00Z',
    },
  ],
  labels: [{ name: 'app', value: 'checkout' }],
  events: [
    {
      type: 'Warning',
      reason: 'BackOff',
      message: 'Back-off restarting failed container',
      count: 6,
      lastAt: '2026-12-25T17:36:00Z',
    },
  ],
  eventsTotal: 1,
  actions: {
    yaml: OPEN,
    edit: closed(KIND_REASON),
    delete: OPEN,
    logs: OPEN,
    terminal: OPEN,
  },
});

export const SERVICE = objectPage('service', 'Service', 'checkout', {
  status: {
    key: 'ready',
    tone: 'success',
    text: null,
    code: null,
    word: 'kube.object.view.readyPods.one',
    count: 1,
  },
  facts: [
    { key: 'kube.object.fact.type', value: 'ClusterIP', mono: false, open: null },
    { key: 'kube.object.fact.cluster_address', value: '10.43.12.8', mono: true, open: null },
    { key: 'kube.object.fact.selector', value: 'app=checkout', mono: true, open: null },
    { key: 'kube.object.fact.pods_ready', value: '1 / 2', mono: false, open: null },
  ],
  ports: [
    { name: 'http', port: 80, target: '8080', protocol: 'TCP', node: null },
    { name: null, port: 9090, target: 'metrics', protocol: 'TCP', node: 30090 },
  ],
  pods: [
    {
      name: 'checkout-6d9f7c-p7d5s',
      namespace: 'shop',
      ready: false,
      node: 'eu-3',
      object: addressOf('pod', 'shop', 'checkout-6d9f7c-p7d5s'),
      createdAt: '2026-12-25T10:00:00Z',
    },
    {
      name: 'checkout-6d9f7c-4kqzt',
      namespace: 'shop',
      ready: true,
      node: 'eu-2',
      object: null,
      createdAt: null,
    },
  ],
  readiness: { ready: 1, total: 2 },
  labels: [
    { name: 'app', value: 'checkout' },
    { name: 'team', value: 'shop' },
  ],
});

export const POD_OF_ONE_CONTAINER: ObjectPage = {
  ...POD,
  containers: [POD.containers[1]],
  readiness: { ready: 0, total: 1 },
};

export const POD_WITH_PORTS: ObjectPage = {
  ...POD,
  containers: [
    {
      ...POD.containers[1],
      ports: [
        { name: 'http', port: 8080, protocol: 'TCP' },
        { name: 'dns', port: 53, protocol: 'UDP' },
      ],
    },
    {
      ...POD.containers[2],
      ports: [
        { name: 'admin', port: 80, protocol: 'TCP' },
        { name: null, port: 8080, protocol: 'TCP' },
      ],
    },
  ],
};

export const POD_WITHOUT_PORTS: ObjectPage = {
  ...POD_WITH_PORTS,
  containers: POD.containers.slice(1),
};

export const CONFIG_MAP = objectPage('config_map', 'ConfigMap', 'checkout-settings', {
  facts: [{ key: 'kube.object.fact.keys', value: '2', mono: false, open: null }],
  keys: [
    { name: 'app.yaml', bytes: 2048, binary: false },
    { name: 'logo.png', bytes: 512, binary: true },
  ],
});

export const INGRESS = objectPage('ingress', 'Ingress', 'shop', {
  facts: [{ key: 'kube.object.fact.ingress_class', value: 'nginx', mono: false, open: null }],
  rules: [
    {
      host: 'shop.example.com',
      path: '/',
      service: 'checkout',
      port: '80',
      open: {
        screen: OBJECT_GET,
        params: { id: addressOf('service', 'shop', 'checkout'), cluster: CLUSTER.id },
      },
    },
    { host: null, path: '/', service: 'fallback', port: null, open: null },
  ],
  tls: [{ hosts: ['shop.example.com'], secret: 'shop-tls' }],
});

export const EMPTY = objectPage('backups.example.com', 'Backup', 'nightly', {
  createdAt: null,
  actions: {
    yaml: OPEN,
    edit: closed(KIND_REASON),
    delete: closed(KIND_REASON),
    logs: closed(KIND_REASON),
  },
});

function wholePage(
  of: string,
  kind: string,
  name: string,
  change: Partial<ObjectPage> = {},
): ObjectPage {
  const object = addressOf(of, '', name);
  return objectPage(of, kind, name, {
    id: `${object}/uid-${name}`,
    object,
    namespace: null,
    actions: {
      yaml: OPEN,
      edit: closed(KIND_REASON),
      delete: closed(KIND_REASON),
      logs: closed(KIND_REASON),
    },
    ...change,
  });
}

function fact(key: string, value: string, mono = false): Fact {
  return { key, value, mono, open: null };
}

export const NODE = wholePage('node', 'Node', 'eu-3', {
  facts: [
    fact('kube.node.fact.status', 'Takes no new pods'),
    fact('kube.node.fact.os', 'Debian GNU/Linux 13 (trixie)'),
    fact('kube.node.fact.kernel', '6.12.57+deb13-cloud-amd64'),
    fact('kube.node.fact.runtime', 'containerd://2.1.4'),
    fact('kube.node.fact.architecture', 'amd64'),
    fact('kube.node.fact.cpu', '7.50'),
    fact('kube.node.fact.memory', '31.3 GiB'),
    fact('kube.node.fact.pods', '110'),
    fact(
      'kube.node.fact.taints',
      `node.kubernetes.io/unschedulable:NoSchedule, example.com/${'dedicated-'.repeat(12)}pool=batch:NoExecute`,
      true,
    ),
    fact('kube.object.fact.pods_ready', '1 / 2'),
  ],
  pods: [
    {
      name: 'checkout-6d9f7c-p7d5s',
      namespace: 'shop',
      ready: false,
      node: 'eu-3',
      object: addressOf('pod', 'shop', 'checkout-6d9f7c-p7d5s'),
      createdAt: null,
    },
    {
      name: 'coredns-7f8d9c-x2lqv',
      namespace: 'kube-system',
      ready: true,
      node: 'eu-3',
      object: addressOf('pod', 'kube-system', 'coredns-7f8d9c-x2lqv'),
      createdAt: null,
    },
  ],
  conditions: [
    {
      type: 'Ready',
      status: 'True',
      reason: 'KubeletReady',
      message: 'kubelet is posting ready status',
      changedAt: '2026-12-22T10:05:00Z',
    },
  ],
  labels: [{ name: 'kubernetes.io/hostname', value: 'eu-3' }],
});

export const BARE_NODE = wholePage('node', 'Node', 'eu-9', {
  createdAt: null,
  facts: [
    fact('kube.node.fact.status', 'Not answering'),
    fact('kube.object.fact.pods_ready', '0 / 0'),
  ],
});

export const NODE_EVENTS_LEFT_OUT: ObjectPage = {
  ...NODE,
  leftOut: ['events'],
  facts: [...NODE.facts, fact('kube.object.fact.events_left_out', 'default')],
};

export const NAMESPACE = wholePage('namespace', 'Namespace', 'shop', {
  facts: [
    fact('kube.namespace.fact.status', 'Active'),
    fact('kube.namespace.fact.workloads', '14'),
    fact('kube.namespace.fact.deployments', '8'),
    fact('kube.namespace.fact.stateful_sets', '2'),
    fact('kube.namespace.fact.daemon_sets', '1'),
    fact('kube.namespace.fact.jobs', '1'),
    fact('kube.namespace.fact.cron_jobs', '2'),
  ],
  labels: [{ name: 'kubernetes.io/metadata.name', value: 'shop' }],
});

export const BARE_NAMESPACE = wholePage('namespace', 'Namespace', 'sandbox', {
  createdAt: null,
  facts: [fact('kube.namespace.fact.workloads', '—')],
});

const LONG_NAME = `checkout-${'very-long-name-'.repeat(14)}end`;

export const LONG: ObjectPage = {
  ...POD,
  name: LONG_NAME,
  namespace: 'shop-production-europe-west-payments-and-checkout-team-space',
  owner: { kind: 'Deployment', name: LONG_NAME, open: null },
  labels: [{ name: `app.kubernetes.io/${'part-'.repeat(12)}of`, value: LONG_NAME }],
};

export const SERVICE_OF_MANY_PORTS: ObjectPage = {
  ...SERVICE,
  name: `checkout-${'very-long-name-'.repeat(3)}end`,
  namespace: 'shop-production-europe-west-payments-and-checkout-team-space',
  ports: [80, 443, 3000, 5432, 6379, 8080, 9090, 9100, 9200].map((port) => ({
    name: null,
    port,
    target: null,
    protocol: 'TCP',
    node: null,
  })),
};

export const PARTIAL: ObjectPage = {
  ...SERVICE,
  owner: { kind: 'Application', name: 'shop', open: null },
  pods: [],
  denied: ['pods', 'events'],
  unread: ['owner'],
};

export const CLOSED_YAML: ObjectPage = {
  ...POD,
  actions: {
    ...POD.actions,
    yaml: closed('kube.object.action.right'),
    logs: closed('kube.object.action.right'),
  },
};

export const TERMINAL_OFF: ObjectPage = {
  ...POD,
  actions: { ...POD.actions, terminal: closed(TERMINAL_OFF_REASON) },
};

function refused(reason: Refusal['reason'], title: string, text: string): ObjectPage {
  const unread = closed('kube.object.action.unread');
  return objectPage('config_map', 'ConfigMap', 'checkout-settings', {
    createdAt: null,
    refusal: { reason, title, text },
    actions: { yaml: unread, edit: unread, delete: unread, logs: unread },
  });
}

export const OUTDATED = refused(
  'outdated',
  'Keel may not look here',
  'The account of Keel in this cluster was created before this section and lacks the right to read it. Its rights need an update',
);

export const FOREIGN = refused(
  'foreign',
  'Keel may not look here',
  'The account from the kubeconfig file has no right to get configmaps in the API group "". Grant it in the cluster and open the section again',
);

export const OUTSIDE = refused(
  'outside',
  'Keel does not see this',
  'Keel is connected to this cluster with chosen namespaces, and this lies outside them',
);

export const LEFT_OUT = refused(
  'left_out',
  'Keel does not read this namespace',
  'Keel is set not to read this namespace. The settings of the cluster say what it reads',
);

export const NOTHING_READ = refused(
  'nothing_read',
  'None of these namespaces can be read',
  'Keel is set to read only namespaces its account is not given. Choose others in the settings of the cluster',
);

export const SECRETS_OFF = refused(
  'secrets_off',
  'Secrets are closed',
  'Reading Secrets is not allowed for this cluster. Allow it in the settings of the cluster',
);

export const ABSENT = refused(
  'absent',
  'There is no such object',
  'The cluster has no object with this address. It may have been deleted meanwhile',
);

export const SILENT = refused(
  'silent',
  'The object was not read',
  'The cluster did not answer in time. Open the page again to repeat',
);

export const OPENED_OBJECT: WorkloadYaml = {
  text: 'apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: checkout-settings\n  namespace: shop\n',
  version: '41',
};

export const LOG_LINES: LogLine[] = [
  { at: '2026-12-25T17:35:58Z', level: 'info', text: 'listening on :8080' },
  { at: '2026-12-25T17:36:00Z', level: 'info', text: 'out of memory' },
];

export const UNTOLD: ObjectPage = {
  ...POD,
  status: null,
  managed: null,
  denied: ['status'],
  unread: ['managed'],
};

export const POD_WITHOUT_STATUS: ObjectPage = { ...POD, status: null };

export const MANAGED_CONFIG_MAP: ObjectPage = {
  ...CONFIG_MAP,
  managed: { by: 'argo', name: 'shop', namespace: 'argocd' },
};

export const PREVIEW: ConfirmPreview = {
  title: 'Delete checkout-settings?',
  text: 'This cannot be undone',
  items: ['ConfigMap shop/checkout-settings'],
};

export const MANAGED_PREVIEW: ConfirmPreview = {
  ...PREVIEW,
  banner: 'Argo CD manages this object, so it stays unless you agree',
  banner_status: 'warning',
  option: {
    param: 'managed',
    label: 'Delete it even so',
    content: {
      text: 'This cannot be undone',
      items: ['ConfigMap shop/checkout-settings: Argo CD may bring it back'],
    },
  },
};

export const CHECKED_OBJECT: WorkloadYamlChecked = {
  unchanged: false,
  before: 'data:\n  level: info\n',
  after: 'data:\n  level: debug\n',
  changes: [{ path: 'data.level', before: 'info', after: 'debug', others: [] }],
  changesTotal: 1,
  pods: null,
  checkedAt: '2026-12-25T18:00:00Z',
};

export const OBJECT_FUNCTIONS: Descriptor[] = [
  ...[OBJECT_GET, OBJECT_YAML, POD_LOG, WORKLOAD_GET, CLUSTER_EDIT, CLUSTER_RIGHTS].map(
    (name) => ({ name }) as Descriptor,
  ),
  {
    name: OBJECT_DELETE,
    key: 'ids',
    result: {
      type: 'object',
      properties: { notices: { type: 'array', 'x-ui': { notice: true } } },
    },
  } as unknown as Descriptor,
];
