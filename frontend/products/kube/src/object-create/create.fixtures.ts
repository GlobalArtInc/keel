import type { Envelope } from '@globalart/keel/meta';
import type { CreateStarted, MadeObject, ObjectsMade, Outcome } from './create';

export const CLUSTER_ID = 'kc_1';

export const SAMPLE = `apiVersion: apps/v1
kind: Deployment
metadata:
  name: my-app
spec:
  replicas: 1
  selector:
    matchLabels:
      app: my-app
  template:
    metadata:
      labels:
        app: my-app
    spec:
      containers:
        - name: my-app
          image: registry.example.com/my-app:1.0
          ports:
            - containerPort: 8080
          resources:
            requests:
              cpu: 100m
              memory: 128Mi
            limits:
              memory: 256Mi`;

export const CHECKOUT = SAMPLE.replaceAll('my-app', 'checkout').replace(
  'checkout:1.0',
  'shop/checkout:3.9.0',
);

export const BROKEN = `apiVersion: v1
kind: ConfigMap
metadata:
  name: returns
data:
  LOG_LEVEL: info
  CURRENCY: EUR
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: returns
spec:
  replicas: 2
  selector:
    matchLabels:
      app: returns
  template:
    metadata:
      labels:
        app: return
    spec:
      containers:
        - name: returns
          envFrom:
            - configMapRef:
                name: returns
---
apiVersion: v1
kind: Service
metadata:
  name: returns
spec:
  selector:
    app: returns
  ports:
    - number: 80`;

export const AGENT = `apiVersion: v1
kind: ConfigMap
metadata:
  name: disk-agent
data:
  interval: 60s
---
apiVersion: v1
kind: Service
metadata:
  name: disk-agent
spec:
  selector:
    app: disk-agent
  ports:
    - port: 9100
---
apiVersion: apps/v1
kind: DaemonSet
metadata:
  name: disk-agent
spec:
  selector:
    matchLabels:
      app: disk-agent
  template:
    metadata:
      labels:
        app: disk-agent
    spec:
      containers:
        - name: agent
          image: registry.example.com/ops/disk-agent:2.1
          securityContext:
            privileged: true`;

export const JOBS = `apiVersion: v1
kind: ConfigMap
metadata:
  name: returns
---
apiVersion: batch/v1
kind: CronJob
metadata:
  name: returns-sync
---
apiVersion: batch/v1
kind: CronJob
metadata:
  name: returns-report
---
apiVersion: v1
kind: Service
metadata:
  name: returns`;

export function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

export function started(change: Partial<CreateStarted> = {}): CreateStarted {
  return {
    cluster: { id: CLUSTER_ID, name: 'production' },
    text: SAMPLE,
    namespace: 'shop-prod',
    refusal: null,
    limits: { objects: 50, kib: 512 },
    ...change,
  };
}

export function object(
  kind: string,
  name: string,
  outcome: Outcome,
  change: Partial<MadeObject> = {},
): MadeObject {
  return {
    line: 1,
    endLine: 1,
    kind,
    namespace: 'shop-prod',
    name,
    outcome,
    error: null,
    reason: null,
    reasons: [],
    warnings: [],
    risks: [],
    manager: null,
    leftOut: [],
    open: null,
    ...change,
  };
}

export function answered(objects: MadeObject[]): ObjectsMade {
  return {
    created: objects.filter((made) => made.outcome === 'created').length,
    objects,
    checkedAt: new Date(2026, 11, 27, 14, 52).toISOString(),
  };
}

export const OPENING = { screen: 'kube.object.get', params: { id: 'kc_1/config_map/shop-prod/a' } };

export const NAMESPACES = {
  data: ['shop-prod', 'shop-stage', 'data'].map((name) => ({ value: name, label: name })),
  more: false,
};

export const CLUSTERS = {
  data: [
    { value: CLUSTER_ID, label: 'production' },
    { value: 'kc_2', label: 'staging' },
  ],
  more: false,
};

export const REFUSED_CHECK = answered([
  object('ConfigMap', 'returns', 'ready', { line: 1, endLine: 7 }),
  object('Deployment', 'returns', 'refused', {
    line: 9,
    endLine: 27,
    reasons: [
      {
        path: 'spec.template.metadata.labels',
        text: 'Invalid value: `selector` does not match template `labels`',
      },
      { path: 'spec.template.spec.containers[0].image', text: 'Required value' },
    ],
  }),
  object('Service', 'returns', 'refused', {
    line: 29,
    endLine: 37,
    reasons: [{ path: 'spec.ports[0].number', text: 'The cluster does not know this field' }],
  }),
]);

export const RISKY_CHECK = answered([
  object('ConfigMap', 'disk-agent', 'ready', { line: 1, endLine: 6 }),
  object('Service', 'disk-agent', 'ready', { line: 8, endLine: 16 }),
  object('DaemonSet', 'disk-agent', 'ready', {
    line: 18,
    endLine: 33,
    risks: [{ code: 'privileged', container: 'agent' }],
    warnings: [
      'would violate PodSecurity "baseline:latest": privileged (container "agent" must not set securityContext.privileged=true)',
    ],
  }),
]);

export const JOBS_CHECK = answered([
  object('ConfigMap', 'returns', 'ready', { line: 1, endLine: 4 }),
  object('CronJob', 'returns-sync', 'ready', { line: 6, endLine: 9 }),
  object('CronJob', 'returns-report', 'ready', { line: 11, endLine: 14 }),
  object('Service', 'returns', 'ready', { line: 16, endLine: 19 }),
]);

export const PARTLY_MADE = answered([
  object('ConfigMap', 'returns', 'created', { line: 1, endLine: 4, open: OPENING }),
  object('CronJob', 'returns-sync', 'created', { line: 6, endLine: 9, open: OPENING }),
  object('CronJob', 'returns-report', 'refused', {
    line: 11,
    endLine: 14,
    reason:
      'exceeded quota: shop-jobs, requested: count/cronjobs.batch=1, used: count/cronjobs.batch=10, limited: count/cronjobs.batch=10',
  }),
  object('Service', 'returns', 'unsent', {
    line: 16,
    endLine: 19,
    reason: 'An object before it was not created',
  }),
]);

export const EXISTING = answered([
  object('Deployment', 'checkout', 'exists', {
    line: 1,
    endLine: 25,
    reason: 'shop-prod/checkout already exists',
    open: { screen: 'kube.workload.get', params: { id: 'wl_1' } },
  }),
]);

export const VIEW_ONLY = started({
  text: '',
  namespace: null,
  refusal: {
    reason: 'create_view_only',
    title: 'Keel only looks at this cluster',
    text: 'Keel is connected without the right to change anything. The level of access is chosen in the settings of the cluster',
  },
});
