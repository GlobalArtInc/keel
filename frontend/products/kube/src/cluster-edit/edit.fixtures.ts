import type { Descriptor } from '@globalart/keel/meta';
import type { Checked } from '../cluster-connect/connect';
import { CLUSTER_EDIT } from '../cluster/cluster';
import type { Connection, Edited } from './edit';

export const PEM =
  '-----BEGIN CERTIFICATE-----\nbm90LWEtY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n';
export const ANSWER = 'kind: Secret\ndata:\n  token: c2VjcmV0LXRva2Vu\n';
export const KUBECONFIG = 'kind: Config\ncontexts: []\nusers: []\n';

export const ALLOWED = [{ name: CLUSTER_EDIT }] as Descriptor[];

export const STORED: Connection = {
  id: '01900000-0000-7000-8000-000000000084',
  name: 'production',
  server: 'https://203.0.113.84:6443',
  authorityUntil: '2027-08-04T12:00:00Z',
  ownAccount: true,
  access: 'work',
  scope: 'all',
  namespaces: [],
  secrets: false,
  state: 'connected',
  version: '1.33.6',
};

export const UNCHANGED: Edited = {
  ...STORED,
  notices: [],
  cleanupCommand: [],
  manifest: null,
  applyCommand: null,
};

export const NARROWED: Edited = {
  ...UNCHANGED,
  access: 'view',
  notices: [
    'The account of Keel in the cluster https://203.0.113.84:6443 still holds its former rights.',
  ],
  cleanupCommand: ['kubectl delete clusterrolebinding keel-access'],
  manifest: 'apiVersion: v1\nkind: ServiceAccount\nmetadata:\n  name: keel\n',
  applyCommand: 'kubectl apply -f keel-access.yaml',
};

export const EXAMINED: Checked = {
  server: STORED.server,
  contexts: [],
  checks: [
    { check: 'answers', namespace: null, result: 'yes', reason: null, version: '1.33.6' },
    { check: 'certificate', namespace: null, result: 'yes', reason: null, version: null },
    { check: 'change', namespace: null, result: 'yes', reason: null, version: null },
    { check: 'secrets', namespace: null, result: 'as_chosen', reason: null, version: null },
    { check: 'metrics', namespace: null, result: 'yes', reason: null, version: null },
  ],
  found: null,
};

export const CONTEXTS: Checked = {
  server: null,
  contexts: [
    { name: 'production', current: true, server: STORED.server, reasons: [] },
    { name: 'staging', current: false, server: 'https://203.0.113.90:6443', reasons: [] },
    { name: 'cloud', current: false, server: null, reasons: ['kube.cluster.error.context.exec'] },
  ],
  checks: [],
  found: null,
};
