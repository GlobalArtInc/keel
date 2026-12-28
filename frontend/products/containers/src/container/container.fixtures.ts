import type { ConfirmPreview, LogLine } from '@globalart/keel/meta';
import en from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import type { ContainerPage, FileRow, PortRow, PublicationRow } from './container';

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;

export const HEALTHY: ContainerPage = {
  id: 'ct_1',
  engineId: '4f1c09e2b7a5',
  isRunning: true,
  name: 'shop-api',
  status: 'running',
  kind: 'own',
  server: 'app-1',
  project: 'shop',
  note: null,
  isStale: false,
  seenAt: '2026-12-25T17:40:00Z',
  reason: null,
  canStart: false,
  canStop: true,
  canRestart: true,
  canRemove: true,
  canUpdate: true,
  canRevert: false,
  canChangePorts: false,
  canChangeFiles: false,
  image: {
    name: 'registry.example.com/shop/api',
    tag: '2.14.0',
    digest: 'sha256:4f1c09e2b7a5d6c8e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b0a92e',
    updateTag: null,
    previous: '2.13.2',
  },
  cpu: 1.4,
  cpuLimit: 2,
  memoryUsed: 412 * MIB,
  memoryLimit: GIB,
  restartsAfterFailure: true,
  startsWithServer: true,
  ports: [
    {
      address: '10.20.0.21',
      serverPort: 8000,
      containerPort: '8080/tcp',
      reach: 'panel',
      forWebsites: true,
    },
  ],
  health: {
    result: 'healthy',
    command: 'curl -f http://localhost:8080/healthz',
    intervalSeconds: 30,
    retries: 3,
  },
  volumes: [
    {
      kind: 'volume',
      name: 'shop-uploads',
      path: '/app/uploads',
      readOnly: false,
      size: 3.4 * GIB,
    },
  ],
  variables: [{ name: 'LOG_LEVEL', value: 'info' }],
  secrets: [
    { name: 'DB_PASSWORD', path: null },
    { name: 'PAYMENT_KEY', path: null },
  ],
};

export const TERMINAL_OFFERED: ContainerPage = {
  ...HEALTHY,
  terminal: { allowed: true, reason: null },
};

export const TERMINAL_REFUSED: ContainerPage = {
  ...HEALTHY,
  status: 'stopped',
  isRunning: false,
  canStart: true,
  canStop: false,
  canRestart: false,
  cpu: null,
  terminal: { allowed: false, reason: 'containers.failed.not_running' },
};

const BARE: Partial<ContainerPage> = {
  project: null,
  canUpdate: false,
  cpuLimit: null,
  memoryLimit: null,
  restartsAfterFailure: null,
  startsWithServer: null,
  health: null,
  volumes: [],
  variables: [],
  secrets: [],
};

export const VIOLATOR: ContainerPage = {
  ...HEALTHY,
  ...BARE,
  id: 'ct_2',
  engineId: '9b2d51a7c0e4',
  name: 'adminer',
  status: 'violates',
  kind: 'violator',
  note: 'It runs with all the rights of the server; the capability SYS_ADMIN is given',
  canRemove: false,
  image: { name: 'adminer', tag: '5.4.1', digest: null, updateTag: null, previous: null },
  cpu: 0,
  memoryUsed: 38 * MIB,
  ports: [
    {
      address: '0.0.0.0',
      serverPort: 8081,
      containerPort: '8080/tcp',
      reach: 'internet',
      forWebsites: false,
    },
  ],
  volumes: [
    { kind: 'folder', name: 'site/uploads', path: '/var/www', readOnly: false, size: null },
  ],
};

export const FOREIGN: ContainerPage = {
  ...HEALTHY,
  ...BARE,
  id: 'ct_3',
  engineId: 'c83a6f10d92b',
  name: 'gitea',
  kind: 'foreign',
  note: 'Not created by Keel. After a restart of the server it will not start by itself',
  canRemove: false,
  image: { name: 'gitea/gitea', tag: '1.25.2', digest: null, updateTag: null, previous: null },
  cpu: 0.02,
  memoryUsed: 204 * MIB,
  ports: [
    {
      address: '127.0.0.1',
      serverPort: 3000,
      containerPort: '3000/tcp',
      reach: 'server',
      forWebsites: true,
    },
    {
      address: '0.0.0.0',
      serverPort: 2222,
      containerPort: '22/tcp',
      reach: 'internet',
      forWebsites: false,
    },
    {
      address: '::',
      serverPort: 2222,
      containerPort: '22/tcp',
      reach: 'internet',
      forWebsites: false,
    },
    {
      address: '',
      serverPort: 3001,
      containerPort: '3001/tcp',
      reach: 'internet',
      forWebsites: false,
    },
  ],
  volumes: [{ kind: 'folder', name: '/srv/gitea', path: '/data', readOnly: false, size: null }],
};

export const SILENT: ContainerPage = {
  ...HEALTHY,
  ...BARE,
  status: 'unknown',
  isStale: true,
  reason: 'The host agent does not answer',
  canStop: false,
  canRestart: false,
  canRemove: false,
  image: { ...HEALTHY.image, previous: null },
  ports: [
    {
      address: '10.20.0.21',
      serverPort: 8000,
      containerPort: '8080/tcp',
      reach: null,
      forWebsites: false,
    },
  ],
};

export const SHOP: ContainerPage = {
  ...HEALTHY,
  ports: [
    {
      address: '127.0.0.1',
      serverPort: 8080,
      containerPort: '8080/tcp',
      reach: 'server',
      forWebsites: true,
    },
    {
      address: '127.0.0.1',
      serverPort: 9090,
      containerPort: '9090/tcp',
      reach: 'server',
      forWebsites: true,
    },
  ],
};

export const FAR: ContainerPage = {
  ...SHOP,
  project: null,
  server: 'app-1',
  ports: [
    {
      address: '10.20.0.5',
      serverPort: 8080,
      containerPort: '8080/tcp',
      reach: 'panel',
      forWebsites: true,
    },
  ],
};

export const UNPUBLISHED_ROW: PublicationRow = {
  id: 'ct_1:9090/tcp',
  container: 'ct_1',
  containerName: 'shop-api',
  port: '9090/tcp',
  address: '127.0.0.1:9090',
  forWebsites: true,
  publication: null,
  domain: null,
  url: null,
  state: null,
  note: null,
  certificate: null,
  certificateUntil: null,
  canPublish: true,
  canEdit: false,
  canUnpublish: false,
};

export const OWNED: ContainerPage = { ...SHOP, project: null, canChangePorts: true };

export const NO_PORTS: ContainerPage = { ...OWNED, ports: [] };

export const EXPOSED: ContainerPage = {
  ...OWNED,
  ports: [
    {
      address: '127.0.0.1',
      serverPort: 8080,
      containerPort: '8080/tcp',
      reach: 'server',
      forWebsites: true,
    },
    {
      address: '203.0.113.10',
      serverPort: 9090,
      containerPort: '9090/tcp',
      reach: 'internet',
      forWebsites: false,
    },
  ],
};

export const FILED: ContainerPage = { ...HEALTHY, project: null, canChangeFiles: true };

export const OPEN_FILE_ROW: FileRow = {
  id: 'ct_1/4f1c09e2b7a5/app.conf',
  container: 'ct_1',
  name: 'app.conf',
  target: '/etc/shop/app.conf',
  size: 1843,
  secret: false,
  canChange: true,
};

export const SECRET_FILE_ROW: FileRow = {
  ...OPEN_FILE_ROW,
  id: 'ct_1/4f1c09e2b7a5/signing.key',
  name: 'signing.key',
  target: '/etc/shop/keys/signing.key',
  size: 1704,
  secret: true,
};

export const LONG_FILE_ROW: FileRow = {
  ...OPEN_FILE_ROW,
  id: 'ct_1/4f1c09e2b7a5/locales',
  name: 'locales',
  target: '/usr/local/share/shop-api/configuration/storefront/locales.production.override.json',
  size: 48_210,
};

export const LOCAL_PORT_ROW: PortRow = {
  id: 'ct_1/127.0.0.1:9090/tcp',
  container: 'ct_1',
  address: '127.0.0.1',
  serverPort: 9090,
  port: '9090/tcp',
  canChange: true,
  canRemove: true,
  canOpen: true,
  canClose: false,
};

export const PUBLISHED_PORT_ROW: PortRow = {
  ...LOCAL_PORT_ROW,
  id: 'ct_1/127.0.0.1:8080/tcp',
  serverPort: 8080,
  port: '8080/tcp',
  canRemove: false,
  canOpen: false,
};

export const EXPOSED_PORT_ROW: PortRow = {
  ...LOCAL_PORT_ROW,
  id: 'ct_1/203.0.113.10:9090/tcp',
  address: '203.0.113.10',
  canOpen: false,
  canClose: true,
};

export const PUBLISHED_ROW: PublicationRow = {
  id: 'ct_1:8080/tcp',
  container: 'ct_1',
  containerName: 'shop-api',
  port: '8080/tcp',
  address: '127.0.0.1:8080',
  forWebsites: true,
  publication: 'pub_1',
  domain: 'api.example.com',
  url: 'https://api.example.com',
  state: 'active',
  note: null,
  certificate: 'issued',
  certificateUntil: '2027-03-27T12:00:00Z',
  canPublish: false,
  canEdit: true,
  canUnpublish: true,
};

export const EXPOSED_ROW: PublicationRow = {
  ...UNPUBLISHED_ROW,
  address: '203.0.113.10:9090',
  forWebsites: false,
  canPublish: false,
};

export const PENDING_ROW: PublicationRow = {
  ...PUBLISHED_ROW,
  certificate: 'pending',
  certificateUntil: null,
};

export const WAITING_ROW: PublicationRow = {
  ...PUBLISHED_ROW,
  id: 'ct_1:3000/tcp',
  port: '3000/tcp',
  publication: 'pub_2',
  domain: 'admin.example.com',
  url: 'https://admin.example.com',
  state: 'waiting',
  note: 'Waits for port 3000/tcp',
};

export const HOSTING_OFF_ROWS: PublicationRow[] = [
  { ...PUBLISHED_ROW, url: null, canEdit: false, canUnpublish: false },
  { ...UNPUBLISHED_ROW, canPublish: false },
];

export const LOG_LINES: LogLine[] = [
  { at: '2026-12-25T17:38:40Z', level: 'info', text: 'POST /v1/orders 201 79 ms order=48212' },
  { at: '2026-12-25T17:38:46Z', level: 'info', text: 'GET /v1/products 200 12 ms' },
  {
    at: '2026-12-25T17:39:44Z',
    level: 'error',
    text: 'POST /v1/orders 502 3004 ms: payment service did not answer in 3 s',
  },
  { at: '2026-12-25T17:39:51Z', level: 'info', text: 'GET /healthz 200 1 ms' },
];

const PUBLISHED_ON = en.containers.container.confirm.remove_published.replace(
  '{domain}',
  'admin.example.com, shop.example.com',
);

export const REMOVE_PUBLISHED: ConfirmPreview = {
  banner: PUBLISHED_ON,
  banner_status: 'warning',
  text: en.containers.container.confirm.remove,
  items: ['shop-api'],
  option: {
    param: 'unpublish',
    label: PUBLISHED_ON,
    always: true,
    content: { items: [] },
  },
};

export const REMOVE_UNPUBLISHED: ConfirmPreview = {
  banner: null,
  text: en.containers.container.confirm.remove,
  items: ['shop-api'],
  option: null,
};
