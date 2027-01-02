import type { TaskDetail } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { APP_ID, DOMAIN, OPERATION_ID, SHOWN_APP, STACK_ID, TASK_ID } from './apps.fixtures';
import type { AppOffer, AppRemoval, AppShown, StackShown } from './apps';

const MEBIBYTE = 1024 * 1024;

export const ADMIN_LOGIN = 'shop';
export const ADMIN_SECRET = 'Sample-Password-7d2K-x9Qm';

export const INSTALLING: AppShown = {
  ...SHOWN_APP,
  state: 'installing',
  step: 'setup',
  stage: 'download',
  url: `http://${DOMAIN}`,
  signIn: null,
  certificate: null,
  task: { id: TASK_ID },
  operation: { id: OPERATION_ID },
  installedAt: null,
  dnsRecord: false,
  canRemove: false,
};

export const OPERATION: TaskDetail = {
  id: OPERATION_ID,
  function: 'containers.stack.apply',
  title: null,
  class: 'long',
  state: 'running',
  progress: 'determinate',
  done: 1,
  total: 2,
  message: '1 of 2: pulling the image',
  resumable: true,
  createdAt: '2026-12-29T21:12:00Z',
  accountId: '01J9ZX000000000000000ACCNT',
  principalId: '01J9ZX000000000000000000ME',
  params: {},
  logTail: [],
};

export const FAILED_INSTALL: AppShown = {
  ...INSTALLING,
  state: 'failed',
  stage: 'prepare',
  operation: null,
  canRetry: true,
  canRemove: true,
  error: {
    key: 'containers.app.error.setup',
    params: {},
    text: 'The database did not start within 5 minutes',
  },
};

export const INSTALLED: AppShown = SHOWN_APP;

export const WAITING: AppShown = { ...SHOWN_APP, passwordWaiting: true };

export const NO_CERTIFICATE: AppShown = {
  ...WAITING,
  url: `http://${DOMAIN}`,
  signIn: `http://${DOMAIN}/wp-login.php`,
  certificate: {
    state: 'failed',
    note: 'Let’s Encrypt could not check the domain: it points to another address.',
    until: null,
  },
};

export const PENDING_CERTIFICATE: AppShown = {
  ...NO_CERTIFICATE,
  certificate: { state: 'pending', note: null, until: null },
};

export const KEPT_APP: AppShown = {
  ...SHOWN_APP,
  state: 'kept',
  url: `http://${DOMAIN}`,
  signIn: null,
  certificate: null,
  stack: null,
  canRetry: true,
  canRemove: true,
};

export const REMOVING_APP: AppShown = {
  ...INSTALLED,
  state: 'removing',
  removal: 'data',
  certificate: null,
  signIn: null,
  task: { id: TASK_ID },
  canRemove: false,
};

export const UNREMOVED: AppShown = {
  ...REMOVING_APP,
  state: 'failed',
  canRemove: true,
  error: {
    key: 'containers.app.error.belongs',
    params: {},
    text: 'A volume of the application is in use',
  },
};

export const APP_STACK: StackShown = {
  id: STACK_ID,
  containers: [
    {
      id: 'c1',
      name: 'wordpress-db',
      service: 'db',
      status: 'running',
      memoryUsed: 188 * MEBIBYTE,
    },
    {
      id: 'c2',
      name: 'wordpress-web',
      service: 'web',
      status: 'running',
      memoryUsed: 312 * MEBIBYTE,
    },
  ],
};

export const SHOW_OFFERS: AppOffer[] = [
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
    fields: [],
    fits: true,
    whyNot: null,
  },
];

export const REMOVAL: AppRemoval = {
  id: APP_ID,
  task: { id: TASK_ID },
  left: [{ kind: 'dns_record', name: DOMAIN }],
};

export const NOT_FOUND: CallError = {
  code: 'not_found',
  key: 'keel.error.not_found',
  params: {},
};

export const UNREACHABLE: CallError = {
  code: 'unavailable',
  key: 'keel.error.unavailable',
  params: { reason: 'the panel restarts' },
};

export const PASSWORD_ERASED: CallError = {
  code: 'conflict',
  key: 'containers.app.error.password_gone',
  params: {},
};
