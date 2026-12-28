import type { ConfirmPreview } from '@globalart/keel/meta';
import stacks from '../../../../../products/containers/crates/containers-stacks/i18n/en.json';
import type { PublicationRow } from '../container/container';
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

export const SHOP_WITH_ENV: StackDetail = {
  ...SHOP,
  files: [
    ...SHOP.files,
    {
      name: 'app.env',
      content: 'APP_MODE=production\nAPP_PORT 8080\n',
      size: 34,
      secret: false,
      set: true,
    },
  ],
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
  websites: [],
  opens: [],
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
    { file: 'app.env', line: 2, column: 1, key: 'containers.compose.bad_env_line', params: {} },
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

const PORTS_FILE = [
  'name: shop',
  'services:',
  '  web:',
  '    image: nginx:1.29.4',
  '    ports:',
  '      - "8090:80"',
  '  api:',
  '    image: registry.example.com/shop/api:2.14.0',
  '    ports:',
  '      - "8000:8080"',
  '',
].join('\n');

export const SHOP_WITH_PORTS: StackDetail = {
  ...SHOP,
  file: PORTS_FILE,
  appliedFile: PORTS_FILE.replace('8090', '8080'),
};

export const WEB_ADDRESS: PublicationRow = {
  id: 'C2:80/tcp',
  container: 'C2',
  containerName: 'shop-web',
  port: '80/tcp',
  address: '127.0.0.1:8080',
  forWebsites: true,
  publication: 'pub_1',
  domain: 'shop.example.com',
  url: 'https://shop.example.com',
  state: 'active',
  note: null,
  certificate: 'issued',
  certificateUntil: '2027-03-27T12:00:00Z',
  canPublish: false,
  canEdit: true,
  canUnpublish: true,
};

export const API_ADDRESS: PublicationRow = {
  id: 'C1:8080/tcp',
  container: 'C1',
  containerName: 'shop-api',
  port: '8080/tcp',
  address: '127.0.0.1:8000',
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

export const LONG_ADDRESS: PublicationRow = {
  ...WEB_ADDRESS,
  domain: 'preview-of-the-autumn-collection.storefront.shop.example.com',
  url: 'https://preview-of-the-autumn-collection.storefront.shop.example.com',
};

export const MOVED: Checked = {
  ...CLEAN,
  websites: [{ service: 'web', domain: 'shop.example.com', from: 8080, to: 8090 }],
  changes: [
    {
      thing: 'container',
      action: 'recreate',
      name: 'shop-web',
      service: 'web',
      why: null,
      reasons: [
        {
          field: 'ports',
          name: '80/tcp',
          was: '127.0.0.1:8080',
          now: '127.0.0.1:8090',
          hidden: false,
          line: 6,
        },
      ],
    },
    ...(CLEAN.changes?.filter((change) => change.action === 'keep') ?? []),
  ],
};

const OPENING_FILE = [
  'name: shop',
  'services:',
  '  web:',
  '    image: nginx:1.29.4',
  '    ports:',
  '      - "203.0.113.10:8443:443"',
  '  api:',
  '    image: registry.example.com/shop/api:2.14.0',
  '',
].join('\n');

export const SHOP_OPENING: StackDetail = {
  ...SHOP,
  file: OPENING_FILE,
  appliedFile: OPENING_FILE.replace('203.0.113.10:', '127.0.0.1:'),
};

export const OPENED: Checked = {
  ...CLEAN,
  opens: [
    {
      service: 'web',
      container: 'shop-web',
      address: '203.0.113.10',
      port: 8443,
      target: 443,
      protocol: 'tcp',
    },
  ],
  changes: [
    {
      thing: 'container',
      action: 'recreate',
      name: 'shop-web',
      service: 'web',
      why: null,
      reasons: [
        {
          field: 'ports',
          name: '443/tcp',
          was: '127.0.0.1:8443',
          now: '203.0.113.10:8443',
          hidden: false,
          line: 6,
        },
      ],
    },
    ...(CLEAN.changes?.filter((change) => change.action === 'keep') ?? []),
  ],
};

const REMOVING_ON = stacks.containers.stack.confirm.remove_published.replace(
  '{domain}',
  'admin.example.com, shop.example.com',
);

export const REMOVE_PLAIN: ConfirmPreview = {
  banner: null,
  items: [],
  option: null,
};

export const REMOVE_PUBLISHED: ConfirmPreview = {
  banner: REMOVING_ON,
  banner_status: 'warning',
  items: [],
  option: {
    param: 'unpublish',
    label: REMOVING_ON,
    always: true,
    content: { items: [] },
  },
};
