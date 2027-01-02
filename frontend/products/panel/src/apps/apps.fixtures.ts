import type { Choice } from '@globalart/keel/meta';
import type {
  AppDefaults,
  AppField,
  AppOffer,
  AppRow,
  AppShown,
  HostingApp,
  HostingCatalog,
  SystemSnapshot,
} from './apps';

const MEBIBYTE = 1024 * 1024;
const GIB = 1024 * MEBIBYTE;

export const APP_ID = '01J9ZX00000000000000000APP';
export const TASK_ID = '01J9ZX0000000000000000TASK';
export const OPERATION_ID = '01J9ZX00000000000000000PER';
export const STACK_ID = '01J9ZX000000000000000STACK';
export const USER_ID = '01J9ZX0000000000000000USER';
export const DOMAIN = 'blog.example.com';
export const ZONE = 'example.com';

export const WORDPRESS: HostingApp = {
  id: 'wordpress',
  name: 'WordPress',
  category: 'site',
  version: 'PHP 8.4',
  website: 'https://wordpress.org',
  license: 'GPL-2.0-or-later',
  memory: { least: 1536, advised: 2048, limit: 1280 },
  disk: 2048,
  fits: true,
  reason: null,
};

export const NEXTCLOUD: HostingApp = {
  id: 'nextcloud',
  name: 'Nextcloud',
  category: 'files',
  version: '35.0.4',
  website: 'https://nextcloud.com',
  license: 'AGPL-3.0-or-later',
  memory: { least: 2800, advised: 3800, limit: 2688 },
  disk: 4096,
  fits: true,
  reason: null,
};

export const GITEA: HostingApp = {
  id: 'gitea',
  name: 'Gitea',
  category: 'code',
  version: '29.0.0',
  website: 'https://about.gitea.com',
  license: 'MIT',
  memory: { least: 900, advised: 1800, limit: 512 },
  disk: 1024,
  fits: true,
  reason: null,
};

export const CATALOG_ON: HostingCatalog = {
  containers: 'on',
  task: null,
  apps: [WORDPRESS, NEXTCLOUD, GITEA],
};

export const CATALOG_OFF: HostingCatalog = { ...CATALOG_ON, containers: 'off' };

export const CATALOG_ENABLING: HostingCatalog = {
  ...CATALOG_ON,
  containers: 'enabling',
  task: { id: TASK_ID },
};

export const CATALOG_FAILED: HostingCatalog = {
  ...CATALOG_ON,
  containers: 'failed',
  task: { id: TASK_ID },
};

export const CATALOG_MISSING: HostingCatalog = { ...CATALOG_ON, containers: 'missing' };

export const CATALOG_SMALL: HostingCatalog = {
  ...CATALOG_ON,
  apps: [WORDPRESS, { ...NEXTCLOUD, fits: false, reason: 'memory' }, GITEA],
};

export const APP_ROW: AppRow = {
  id: APP_ID,
  app: 'wordpress',
  name: 'wordpress',
  domain: DOMAIN,
  state: 'running',
  step: 'done',
  version: 'PHP 8.4',
  changedByHand: false,
  canRetry: false,
  canRemove: true,
  removal: null,
};

export const APP_ROWS: AppRow[] = [
  APP_ROW,
  {
    ...APP_ROW,
    id: '01J9ZX0000000000000000APP2',
    app: 'gitea',
    name: 'gitea',
    domain: 'git.example.com',
    state: 'installing',
    step: 'setup',
    version: '29.0.0',
    canRemove: false,
  },
  {
    ...APP_ROW,
    id: '01J9ZX0000000000000000APP3',
    app: 'nextcloud',
    name: 'nextcloud',
    domain: 'cloud.example.org',
    state: 'kept',
    version: '35.0.4',
    canRetry: true,
  },
];

export const SHOWN_APP: AppShown = {
  ...APP_ROW,
  error: null,
  stack: STACK_ID,
  user: 'shop',
  url: `https://${DOMAIN}`,
  signIn: `https://${DOMAIN}/wp-login.php`,
  adminLogin: 'shop',
  passwordWaiting: false,
  volumes: ['wordpress_site', 'wordpress_db'],
  backedUp: false,
  certificate: { state: 'issued', note: null, until: '2027-03-29T21:14:00Z' },
  task: null,
  installedAt: '2026-12-29T21:14:00Z',
  dnsRecord: true,
  stage: 'done',
  operation: null,
};

const FIELDS: AppField[] = [
  { name: 'title', kind: 'text', max: 100, default: null },
  { name: 'adminLogin', kind: 'login', max: 60, default: null },
  { name: 'adminEmail', kind: 'email', max: 100, default: null },
];

export const APP_OFFERS: AppOffer[] = [
  {
    id: 'wordpress',
    name: 'WordPress',
    version: 'PHP 8.4',
    revision: 1,
    category: 'site',
    website: 'https://wordpress.org',
    license: 'GPL-2.0-or-later',
    memory: { least: 1536, advised: 2048 },
    limits: [
      { service: 'db', memory: 512 },
      { service: 'web', memory: 768 },
    ],
    disk: 2048,
    fields: FIELDS,
    fits: true,
    whyNot: null,
  },
  {
    id: 'nextcloud',
    name: 'Nextcloud',
    version: '35.0.4',
    revision: 1,
    category: 'files',
    website: 'https://nextcloud.com',
    license: 'AGPL-3.0-or-later',
    memory: { least: 2800, advised: 3800 },
    limits: [
      { service: 'cron', memory: 512 },
      { service: 'db', memory: 512 },
      { service: 'redis', memory: 128 },
      { service: 'web', memory: 1536 },
    ],
    disk: 4096,
    fields: FIELDS.slice(1),
    fits: true,
    whyNot: null,
  },
  {
    id: 'gitea',
    name: 'Gitea',
    version: '29.0.0',
    revision: 1,
    category: 'code',
    website: 'https://about.gitea.com',
    license: 'MIT',
    memory: { least: 900, advised: 1800 },
    limits: [{ service: 'web', memory: 512 }],
    disk: 1024,
    fields: FIELDS,
    fits: true,
    whyNot: null,
  },
];

export const USERS: Choice[] = [{ value: USER_ID, label: 'shop' }];

export const DEFAULTS: AppDefaults = {
  user: USER_ID,
  users: USERS,
  name: 'wordpress',
  letsEncrypt: true,
  dnsOffered: true,
  ip: '192.0.2.10',
  warnings: [],
  blockers: [],
};

export const SYSTEM: SystemSnapshot = {
  system: {
    memory: { total: 3.8 * GIB, used: 1.4 * GIB },
    disks: [{ mount: '/', total: 40 * GIB, used: 9.4 * GIB }],
  },
};
