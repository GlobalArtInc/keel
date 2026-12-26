import type { Descriptor } from '@globalart/keel/meta';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { WORKLOAD_GET } from '../workload/workload';
import { SECRET_GET, SECRET_REVEAL, type Revealed, type SecretPage } from './secret';

const CLUSTER = { id: '01900000-0000-7000-8000-000000000084', name: 'production' };

function secretPage(name: string, change: Partial<SecretPage> = {}): SecretPage {
  const object = `${CLUSTER.id}/secret/shop/${name}`;
  return {
    id: `${object}/uid-${name}`,
    object,
    cluster: CLUSTER,
    kind: 'Secret',
    name,
    namespace: 'shop',
    type: 'Opaque',
    immutable: false,
    createdAt: '2026-12-22T10:00:00Z',
    refusal: null,
    managed: null,
    owner: null,
    keys: [],
    labels: [],
    events: [],
    denied: [],
    unread: [],
    actions: { reveal: { allowed: true, reason: null } },
    ...change,
  };
}

export const SECRET = secretPage('checkout-env', {
  owner: {
    kind: 'Deployment',
    name: 'checkout',
    open: { screen: WORKLOAD_GET, params: { id: 'wl_1' } },
  },
  keys: [
    { name: 'DATABASE_URL', bytes: 46, binary: false },
    { name: 'app.yaml', bytes: 2048, binary: false },
    { name: 'keystore.p12', bytes: 4096, binary: true },
  ],
  labels: [{ name: 'app', value: 'checkout' }],
  events: [
    {
      type: 'Normal',
      reason: 'Updated',
      message: 'Secret was written again',
      count: 2,
      lastAt: '2026-12-25T17:36:00Z',
    },
  ],
});

export const FLUX_SECRET: SecretPage = {
  ...SECRET,
  managed: { by: 'flux', name: 'apps', namespace: 'flux-system' },
};

export const BINARY_SECRET = secretPage('checkout-keystore', {
  keys: [{ name: 'keystore.p12', bytes: 4096, binary: true }],
});

export const NO_REVEAL_SECRET: SecretPage = {
  ...SECRET,
  actions: { reveal: { allowed: false, reason: 'kube.object.action.right' } },
};

export const SECRETS_OFF_SECRET = secretPage('checkout-env', {
  type: null,
  createdAt: null,
  refusal: {
    reason: 'secrets_off',
    title: 'Secrets are closed',
    text: 'Reading Secrets is not allowed for this cluster. Allow it in the settings of the cluster',
  },
  actions: { reveal: { allowed: false, reason: null } },
});

export const REVEALED: Revealed = {
  key: 'DATABASE_URL',
  value: 'first line of an example value\nsecond line of an example value',
  binary: false,
  bytes: 62,
};

export const SECRET_FUNCTIONS: Descriptor[] = [
  SECRET_GET,
  SECRET_REVEAL,
  WORKLOAD_GET,
  CLUSTER_EDIT,
  CLUSTER_RIGHTS,
].map((name) => ({ name }) as Descriptor);
