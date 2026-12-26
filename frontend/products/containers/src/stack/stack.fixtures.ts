import type { Checked, StackDetail, StackPlan } from './stack';

export const FILE = [
  'name: shop',
  'services:',
  '  web:',
  '    image: nginx:1.29.4',
  '  api:',
  '    image: registry.example.com/shop/api:2.14.0',
  '',
].join('\n');

const MEMBER = { health: null, status: 'running', cpu: 2, memoryUsed: 50331648 };

export const SHOP: StackDetail = {
  id: 'K4',
  server: 'S1',
  serverName: 'app-1',
  name: 'shop',
  state: 'running',
  error: null,
  revision: 3,
  applied: true,
  file: FILE,
  appliedFile: FILE.replace('1.29.4', '1.29.2'),
  variables: [
    { name: 'DB_PASSWORD', value: null, secret: true, set: true },
    { name: 'PUBLIC_URL', value: 'https://shop.example.com', secret: false, set: true },
  ],
  files: [{ name: 'nginx.conf', content: 'events {}\n', size: 10, secret: false, set: true }],
  containers: [
    { ...MEMBER, id: 'C1', name: 'shop-api', service: 'api' },
    { ...MEMBER, id: 'C2', name: 'shop-web', service: 'web' },
  ],
  volumes: ['shop-uploads'],
  operation: null,
  canStart: false,
  canStop: true,
  canRestart: true,
  canRemove: true,
  canDelete: false,
};

export const CLEAN: Checked = {
  applicable: true,
  refusals: [],
  blocked: [],
  services: [
    {
      name: 'web',
      container: 'shop-web',
      image: 'nginx:1.29.4',
      ports: [],
      volumes: [
        { kind: 'file', source: 'nginx.conf', target: '/etc/nginx/nginx.conf', readOnly: true },
      ],
    },
  ],
  missingVariables: [],
  missingFiles: [],
  notes: [],
  folders: [],
  changes: [
    {
      thing: 'container',
      action: 'recreate',
      name: 'shop-web',
      service: 'web',
      why: null,
      reasons: [
        {
          field: 'image',
          name: null,
          was: 'nginx:1.29.2',
          now: 'nginx:1.29.4',
          hidden: false,
          line: 4,
        },
      ],
    },
    {
      thing: 'container',
      action: 'keep',
      name: 'shop-api',
      service: 'api',
      why: null,
      reasons: [],
    },
    {
      thing: 'volume',
      action: 'keep',
      name: 'shop-uploads',
      service: null,
      why: null,
      reasons: [],
    },
  ],
  changesUnknown: false,
  unrecorded: false,
};

export const PLAN: StackPlan = { revision: 3, plan: 'plan-one', checked: CLEAN };

export const REFUSED: Checked = {
  ...CLEAN,
  applicable: false,
  changes: null,
  refusals: [
    { file: null, line: 4, column: 5, key: 'containers.compose.build', params: {} },
    { file: 'nginx.conf', line: 1, column: 1, key: 'containers.compose.tab', params: {} },
  ],
};

export const FOREIGN: Checked = {
  ...CLEAN,
  applicable: false,
  changes: null,
  blocked: [{ key: 'containers.stack.error.foreign', params: { name: 'shop' } }],
};

export const MISSING: Checked = {
  ...CLEAN,
  applicable: false,
  changes: null,
  missingVariables: ['PAYMENT_KEY'],
};
