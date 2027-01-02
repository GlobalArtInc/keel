import { ActivatedRoute, convertToParamMap, type Routes } from '@angular/router';
import { KeelClient, type TaskRow } from '@globalart/keel/client';
import type {
  BootMenuGroup,
  Boot,
  Choice,
  Choices,
  Descriptor,
  HomePayload,
} from '@globalart/keel/meta';
import { KeelScreenComponent, SCREEN_PATH } from '@globalart/keel/renderer';
import {
  ACCOUNT_ID,
  KEEL_BOOT,
  KEEL_PRINCIPALS,
  KeelMockClient,
  PRINCIPAL_ID,
  actingAs,
  catalogueOf,
  descriptorOf,
  errorEnvelope,
  keelDump,
  okEnvelope,
  pageEnvelope,
  withKeel,
  type CannedAnswer,
} from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import { expect, screen, userEvent, waitFor, within } from 'storybook/test';
import en from '../../../../../crates/kernel/i18n/en.json';
import { KeelHomeComponent } from './home/home.component';
import { KeelLayoutComponent, SIDEBAR_STORAGE_KEY } from './layout/layout.component';
import { AUTH_KEY_KEY, AUTH_KEY_OTHER_KEY, KeelLoginComponent } from './login/login.component';
import { KeelSetupComponent } from './login/setup.component';
import { screenRoutes } from './routes';
import { TOTP_ENROLL } from './security/totp';
import { provideKeelShellViews } from './views';

interface ShellArgs {
  screen: 'layout' | 'login' | 'setup';
}

const ACCOUNTS: Choices = {
  data: [
    { value: ACCOUNT_ID, label: 'Root account' },
    { value: '01J8A0000000000000000000A2', label: 'Acme Ltd' },
  ],
  more: false,
};

const NOTES = [
  {
    id: '01J8A0000000000000000000N1',
    accountId: ACCOUNT_ID,
    title: 'Renew the certificates',
    body: 'Every host of the cluster, before the end of the month.',
    kind: 'todo',
    tags: ['ops', 'tls'],
    due: '2026-09-30',
    createdAt: '2026-09-01T09:30:00.000Z',
    updatedAt: '2026-09-12T16:30:00.000Z',
  },
  {
    id: '01J8A0000000000000000000N2',
    accountId: ACCOUNT_ID,
    title: 'Release notes 0.1',
    body: 'Draft the notes for the first release.',
    kind: 'memo',
    tags: ['docs'],
    due: null,
    createdAt: '2026-09-03T11:30:00.000Z',
    updatedAt: '2026-09-10T08:30:00.000Z',
  },
];

const ACCOUNT_ROWS = [
  {
    id: ACCOUNT_ID,
    kind: 'root',
    parentId: null,
    path: ACCOUNT_ID,
    state: 'active',
    externalId: null,
    origin: 'install',
    createdAt: '2026-09-01T08:30:00.000Z',
    updatedAt: '2026-09-01T08:30:00.000Z',
  },
  {
    id: '01J8A0000000000000000000A2',
    kind: 'customer',
    parentId: ACCOUNT_ID,
    path: `${ACCOUNT_ID}/01J8A0000000000000000000A2`,
    state: 'active',
    externalId: 'crm-4711',
    origin: 'api',
    createdAt: '2026-09-05T10:30:00.000Z',
    updatedAt: '2026-09-11T17:30:00.000Z',
  },
];

const PROBLEM_KEY = 'note.overdue';
const PROBLEM_TEXT = 'A note is overdue';
const PROBLEM = {
  id: '01J8A0000000000000000000P1',
  key: PROBLEM_KEY,
  subject: ACCOUNT_ID,
  severity: 'warning',
  params: { count: 1 },
  accountId: ACCOUNT_ID,
  source: 'poll',
  count: 1,
  open: true,
  raisedAt: '2026-09-12T08:00:00.000Z',
  updatedAt: '2026-09-12T08:00:00.000Z',
  clearedAt: null,
};

const MESSAGES_ROWS = [
  {
    id: '01J8A0000000000000000000M1',
    key: 'notify.problem.raised',
    params: PROBLEM,
    level: 'warning',
    source: 'problem',
    problem: PROBLEM.id,
    unread: true,
    readAt: null,
    createdAt: '2026-09-12T08:00:00.000Z',
  },
];

function job(id: string, state: TaskRow['state'], done: number, total: number): TaskRow {
  return {
    id,
    function: 'note.export',
    class: 'export',
    state,
    progress: `${done}/${total}`,
    done,
    total,
    resumable: true,
    requestId: `req-${id.slice(-2)}`,
    createdAt: '2026-09-12T09:00:00.000Z',
    accountId: ACCOUNT_ID,
    principalId: '01J8A0000000000000000000U1',
  };
}

const JOBS = [
  job('01J8A0000000000000000000J1', 'running', 2, 4),
  job('01J8A0000000000000000000J2', 'done', 3, 3),
];

const TITLED_JOBS = [
  ...JOBS,
  {
    ...job('01J8A0000000000000000000J3', 'done', 1, 1),
    function: 'containers.container.operation.run',
    title: { key: 'containers.task.container.restart', params: { name: 'nginx' } },
  },
  {
    ...job('01J8A0000000000000000000J4', 'failed', 2, 5),
    function: 'containers.container.operation.run',
    title: {
      key: 'containers.task.image.pull',
      params: { name: 'ghcr.io/example/shop-api:2.4' },
    },
  },
  {
    ...job('01J8A0000000000000000000J5', 'done', 1, 1),
    function: 'containers.container.operation.run',
  },
  {
    ...job('01J8A0000000000000000000J6', 'interrupted', 0, 1),
    function: 'containers.container.operation.run',
    title: {
      key: 'containers.task.container.restart',
      params: { name: `shop_${'checkout_worker_'.repeat(10)}blue` },
    },
  },
];

const TASK_MESSAGES = {
  containers: {
    container: { operation: { run: { title: 'Action with containers' } } },
    task: { container: { restart: 'Restart {name}' }, image: { pull: 'Pull the image {name}' } },
  },
};

const PRINCIPAL_ROWS = [
  {
    id: '01J8A0000000000000000000B1',
    accountId: ACCOUNT_ID,
    login: 'root',
    level: 'admin',
    role: 'owner',
    state: 'active',
    lang: 'en',
    aclGen: 1,
    createdAt: '2026-09-01T00:00:00Z',
  },
];

const CALLS: Record<string, CannedAnswer> = {
  'note.list': pageEnvelope(NOTES),
  'keel.principal.list': pageEnvelope(PRINCIPAL_ROWS),
  'settings.pref.get': okEnvelope({ key: 'columns', value: null }),
  'keel.account.list': pageEnvelope(ACCOUNT_ROWS),
  'keel.account.options': okEnvelope(ACCOUNTS),
  'task.list': pageEnvelope(JOBS),
  'task.get': okEnvelope({ ...JOBS[0], params: {}, logTail: ['exported Alpha', 'exported Beta'] }),
  'notify.message.list': pageEnvelope(MESSAGES_ROWS),
  'notify.problem.list': pageEnvelope([{ ...PROBLEM, text: PROBLEM_TEXT }]),
  'auth.session.active': pageEnvelope([]),
  'audit.list': pageEnvelope([]),
  'keel.widget.accounts': okEnvelope({ value: 42, unit: 'count', series: 'keel.accounts' }),
  'dns.widget.zones': okEnvelope({ value: 7, unit: 'count' }),
  'stats.series': okEnvelope({
    key: 'keel.accounts',
    unit: 'count',
    resolution: 'hour',
    points: [38, 40, 42].map((value, day) => ({
      at: `2026-09-2${day}T00:00:00Z`,
      value,
      min: value,
      max: value,
      sum: value,
      count: 1,
    })),
  }),
};

const HEADER_HEIGHT = 56;
const CONTROL_SIZE = 32;

const FIXTURE_MESSAGES = {
  menu: { dns: 'DNS', hosting: 'Hosting' },
  product: { dns: { brand: 'KeelDNS' }, panel: { brand: 'KeelPanel' } },
  dns: { zone: { list: { title: 'Zones' } } },
  hosting: { site: { list: { title: 'Sites' } } },
};

const BRANCHED_MESSAGES = {
  ...en,
  story: {
    menu: {
      title: 'Platform',
      notes: 'Notes',
      access: 'Access',
      accounts: 'Accounts',
      people: 'People',
      records: 'Records',
      audit: 'Audit',
    },
  },
};

const BRANCHED_MENU: BootMenuGroup = {
  id: 'story',
  label: 'story.menu.title',
  icon: 'ship-wheel',
  items: [
    {
      path: 'story/area',
      label: 'story.menu.title',
      func: 'note.list',
      icon: 'ship-wheel',
      own_menu: true,
      children: [
        { path: 'story/area/notes', label: 'story.menu.notes', func: 'note.list' },
        {
          path: 'story/area/access',
          label: 'story.menu.access',
          func: 'keel.account.list',
          children: [
            {
              path: 'story/area/access/accounts',
              label: 'story.menu.accounts',
              func: 'keel.account.list',
            },
            {
              path: 'story/area/access/people',
              label: 'story.menu.people',
              func: 'keel.principal.list',
            },
          ],
        },
        {
          path: 'story/area/records',
          label: 'story.menu.records',
          func: 'audit.list',
          children: [
            { path: 'story/area/records/audit', label: 'story.menu.audit', func: 'audit.list' },
          ],
        },
      ],
    },
  ],
};

const GROWN_MESSAGES = {
  ...en,
  story: {
    menu: {
      title: 'Kubernetes',
      cluster: 'Cluster',
      notes: 'Overview',
      custom: 'Custom',
      definitions: 'Definitions',
      autoscalers: 'Vertical Pod Autoscalers',
    },
  },
};

const GROWN_MENU: BootMenuGroup = {
  id: 'story',
  label: 'story.menu.title',
  icon: 'ship-wheel',
  items: [
    {
      path: 'story/area',
      label: 'story.menu.title',
      func: 'note.list',
      icon: 'ship-wheel',
      own_menu: true,
      switcher: { label: 'story.menu.cluster', func: 'kube.cluster.options', param: 'cluster' },
      children: [
        { path: 'story/area/notes', label: 'story.menu.notes', func: 'note.list' },
        {
          path: 'story/area/autoscalers',
          label: 'story.menu.autoscalers',
          func: 'kube.vpa.list',
          scoped: true,
        },
        {
          path: 'story/area/custom',
          label: 'story.menu.custom',
          func: 'kube.definition.list',
          icon: 'puzzle',
          growth: { func: 'kube.custom.options', to: 'kube.custom.list', param: 'kind' },
          children: [
            {
              path: 'story/area/custom/definitions',
              label: 'story.menu.definitions',
              func: 'kube.definition.list',
              scoped: true,
            },
          ],
        },
      ],
    },
  ],
};

function kind(group: string, value: string, label: string): Choice {
  return { group, value: `${value}.${group}`, label };
}

const GROWN_CALLS: Record<string, CannedAnswer> = {
  ...CALLS,
  'kube.cluster.options': okEnvelope({
    data: [{ value: 'c1', label: 'production', tone: 'success' }],
    more: false,
  }),
  'kube.custom.options': okEnvelope({
    data: [
      kind('acme.cert-manager.io', 'challenges', 'Challenge'),
      {
        ...kind('autoscaling.k8s.io', 'verticalpodautoscalers', 'Vertical Pod Autoscaler'),
        to: 'kube.vpa.list',
      },
      kind(
        'autoscaling.k8s.io',
        'verticalpodautoscalercheckpoints',
        'Vertical Pod Autoscaler Checkpoint',
      ),
      kind('cert-manager.io', 'certificates', 'Certificate'),
      kind('gateway.networking.k8s.io', 'httproutes', 'HTTP Route'),
      kind('monitoring.coreos.com', 'servicemonitors', 'Service Monitor'),
      kind('postgresql.cnpg.io', 'clusters', 'Cluster'),
    ],
    more: false,
  }),
};

function routesTo(home: string): Routes {
  return [
    { path: SCREEN_PATH, children: screenRoutes([]) },
    { path: '', pathMatch: 'full', redirectTo: `${SCREEN_PATH}/${home}` },
  ];
}

function speaking(boot: Boot, lang: string): Boot {
  return boot.principal ? { ...boot, principal: { ...boot.principal, lang } } : boot;
}

function demoOnly(boot: Boot): Boot {
  const others = new Set(
    boot.products.filter((product) => product.id !== 'demo').map((product) => product.id),
  );
  return {
    ...boot,
    products: boot.products.filter((product) => !others.has(product.id)),
    brand: KEEL_BOOT.one.brand,
    menu: boot.menu.filter((group) => !others.has(group.product ?? '')),
  };
}

function actingBoot(): Boot {
  const alice = KEEL_PRINCIPALS.user;
  const root = KEEL_PRINCIPALS.admin;
  if (alice === null || root === null) {
    throw new Error('the user and admin fixtures are principals');
  }
  return { ...demoOnly(keelDump('user').boot), principal: actingAs(alice, root) };
}

function brandTextOf(root: HTMLElement): string | null {
  return root.querySelector('phx-brand-logo .brand')?.textContent?.trim() ?? null;
}

function groupsOf(root: HTMLElement): string[] {
  const groups = [...root.querySelectorAll<HTMLElement>('phx-sidebar-group.group')];
  return [...new Set(groups.map((group) => group.dataset['group'] ?? ''))];
}

function areasShown(root: HTMLElement): string[] {
  return [...root.querySelectorAll<HTMLElement>('keel-areas a[data-area]')].map(
    (area) => area.dataset['area'] ?? '',
  );
}

function found(root: HTMLElement, selector: string): HTMLElement {
  const element = root.querySelector<HTMLElement>(selector);
  if (element === null) {
    throw new Error(`nothing at ${selector}`);
  }
  return element;
}

function captionsOf(root: HTMLElement): number {
  return root.querySelectorAll('phx-sidebar .eyebrow').length;
}

const KEY_ROUTE = {
  provide: ActivatedRoute,
  useValue: { snapshot: { queryParamMap: convertToParamMap({ key: 'kok_story' }) } },
};

const meta: Meta<ShellArgs> = {
  title: 'Shell',
  decorators: [
    moduleMetadata({ imports: [KeelLayoutComponent, KeelLoginComponent, KeelSetupComponent] }),
  ],
  parameters: { layout: 'fullscreen' },
  argTypes: { screen: { control: false } },
  args: { screen: 'layout' },
  render: (args) => ({
    props: args,
    template: `
      @if (screen === 'login') {
        <keel-login />
      } @else if (screen === 'setup') {
        <keel-setup key="kok_story" />
      } @else {
        <keel-layout />
      }
    `,
  }),
};

export default meta;
type Story = StoryObj<ShellArgs>;

export const NoProduct: Story = {
  decorators: [
    withKeel({ boot: KEEL_BOOT.none, calls: CALLS, routes: routesTo('keel.account.list') }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByRole('tree', { name: 'Accounts' });
    await expect(areasShown(canvasElement)).toEqual(['monitor', 'system']);
    await expect(canvasElement.querySelector('keel-areas .glyph')).not.toBeNull();
    await expect(canvasElement.querySelector('phx-brand-logo')).toBeNull();
    await expect(groupsOf(canvasElement)).toEqual(['system']);
    await expect(captionsOf(canvasElement)).toBe(0);
    await expect(canvas.getByRole('heading', { name: /Accounts$/ })).toBeInTheDocument();
  },
};

export const OneProduct: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    await expect(areasShown(canvasElement)).toEqual(['demo', 'monitor', 'system']);
    await expect(groupsOf(canvasElement)).toEqual(['demo']);
    await expect(captionsOf(canvasElement)).toBe(0);
    await expect(canvas.getByRole('link', { name: /Notes/ })).toBeInTheDocument();
    await expect(canvas.getByRole('heading', { name: 'Notes' })).toBeInTheDocument();
  },
};

export const ClientWithOneArea: Story = {
  name: 'Client with one area',
  decorators: [
    withKeel({
      level: 'user',
      boot: demoOnly(keelDump('user').boot),
      calls: CALLS,
      routes: routesTo('note.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    await expect(canvasElement.querySelector('keel-areas')).toBeNull();
    await expect(brandTextOf(canvasElement)).toBe('Keel Demo');
    await expect(canvasElement.querySelector('phx-brand-logo .sign')).not.toBeNull();
    await expect(canvasElement.querySelector('phx-brand-logo img')).toBeNull();
    await expect(groupsOf(canvasElement)).toEqual(['demo']);
    await expect(
      canvasElement.querySelectorAll('phx-sidebar-group.group.divided').length,
    ).toBeGreaterThan(0);
  },
};

export const ProductMenuBranch: Story = {
  decorators: [
    withKeel({
      boot: { ...speaking(KEEL_BOOT.two, 'en'), menu: [BRANCHED_MENU] },
      calls: CALLS,
      messages: BRANCHED_MESSAGES,
      routes: routesTo('keel.principal.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    const access = await canvas.findByRole('button', { name: 'Access' });
    const records = canvas.getByRole('button', { name: 'Records' });
    await waitFor(() => expect(access).toHaveAttribute('aria-expanded', 'true'));
    await expect(records).toHaveAttribute('aria-expanded', 'false');
    await userEvent.click(records);
    await expect(access).toHaveAttribute('aria-expanded', 'false');
    await expect(records).toHaveAttribute('aria-expanded', 'true');
    await userEvent.click(access);
    await expect(records).toHaveAttribute('aria-expanded', 'false');
  },
};

export const ProductMenuGrown: Story = {
  decorators: [
    withKeel({
      boot: { ...speaking(KEEL_BOOT.two, 'en'), menu: [GROWN_MENU] },
      calls: GROWN_CALLS,
      messages: GROWN_MESSAGES,
      routes: routesTo('note.list'),
    }),
  ],
  loaders: [
    () => {
      for (const key of Object.keys(localStorage)) {
        if (key.startsWith('keel.workspace.') || key.startsWith('keel.menu.')) {
          localStorage.removeItem(key);
        }
      }
      return Promise.resolve({});
    },
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.click(await canvas.findByRole('button', { name: 'Custom' }));
    const group = await canvas.findByRole('button', { name: 'autoscaling.k8s.io' });
    await userEvent.click(group);
    const first = canvas.getByRole('link', { name: 'Vertical Pod Autoscaler' });
    await userEvent.click(first);
    await waitFor(() => expect(first).toHaveAttribute('aria-current', 'page'));
    await expect(group).toHaveAttribute('aria-expanded', 'true');
    await expect(canvas.getByRole('button', { name: 'cert-manager.io' })).toHaveAttribute(
      'aria-expanded',
      'false',
    );
  },
};

export const TwoProducts: Story = {
  decorators: [
    withKeel({
      boot: speaking(KEEL_BOOT.two, 'en'),
      calls: CALLS,
      messages: FIXTURE_MESSAGES,
      routes: routesTo('keel.account.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByRole('tree', { name: 'Accounts' });
    await expect(areasShown(canvasElement)).toEqual(['dns', 'hosting', 'account']);
    await expect(groupsOf(canvasElement)).toEqual(['account']);
    await expect(captionsOf(canvasElement)).toBe(0);
    await userEvent.click(found(canvasElement, 'keel-areas a[data-area="dns"]'));
    await waitFor(() => expect(groupsOf(canvasElement)).toEqual(['dns']));
    await expect(canvas.getByRole('link', { name: /Zones/ })).toBeInTheDocument();
  },
};

export const CompactHeader: Story = {
  decorators: [
    withKeel({
      boot: speaking(KEEL_BOOT.two, 'en'),
      calls: CALLS,
      messages: FIXTURE_MESSAGES,
      routes: routesTo('keel.account.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByRole('tree', { name: 'Accounts' });
    const header = canvasElement.querySelector<HTMLElement>('phx-sidebar .panel > .header');
    await expect(header?.offsetHeight).toBe(HEADER_HEIGHT);
    const pin = found(canvasElement, 'phx-sidebar .actions button.pin');
    await expect(pin.offsetHeight).toBe(CONTROL_SIZE);
    await expect(found(canvasElement, 'keel-menu-head h2')).toHaveTextContent('Account');
  },
};

export const CollapsedMenu: Story = {
  name: 'Collapsed menu',
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  loaders: [
    () => {
      localStorage.setItem(SIDEBAR_STORAGE_KEY, 'true');
      return Promise.resolve({});
    },
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    const side = found(canvasElement, '.side');
    const menu = found(canvasElement, 'phx-sidebar');
    await waitFor(() => expect(menu).toHaveClass('compact'));
    await expect(areasShown(canvasElement)).toEqual(['demo', 'monitor', 'system']);
    await userEvent.hover(side);
    await waitFor(() => expect(menu).toHaveClass('floating'));
    await userEvent.unhover(side);
    await waitFor(() => expect(menu).toHaveClass('compact'));
    localStorage.removeItem(SIDEBAR_STORAGE_KEY);
  },
};

export const ActingAs: Story = {
  name: 'Acting as',
  decorators: [
    withKeel({ level: 'user', boot: actingBoot(), calls: CALLS, routes: routesTo('note.list') }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    await expect(canvasElement.querySelector('[data-acting-as]')).toHaveTextContent(
      'You are acting as alice',
    );
    await expect(canvasElement.querySelector('.banner [data-acting-as]')).not.toBeNull();
    await expect(
      canvas.getByRole('button', { name: 'Return to your own session' }),
    ).toBeInTheDocument();
    await expect(groupsOf(canvasElement)).toEqual(['demo']);
    await expect(captionsOf(canvasElement)).toBe(0);
  },
};

export const Login: Story = {
  args: { screen: 'login' },
  decorators: [
    withKeel({
      level: 'guest',
      boot: demoOnly(keelDump('guest').boot),
      calls: {
        'auth.method.offered': okEnvelope({ methods: [], passkey: false, rememberDays: 30 }),
        'auth.login': errorEnvelope({ code: 'unauthenticated', key: 'auth.error.credentials' }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('Keel Demo')).toBeInTheDocument();
    await userEvent.type(canvas.getByLabelText(/^Login/), 'alice');
    await userEvent.type(canvas.getByLabelText(/^Password/), 'wrong');
    await userEvent.click(canvas.getByRole('button', { name: 'Sign in' }));
    await expect(await canvas.findByRole('alert')).toHaveTextContent(
      'The login or the password is wrong',
    );
  },
};

export const SignInWays: Story = {
  name: 'Ways to sign in',
  args: { screen: 'login' },
  decorators: [
    withKeel({
      level: 'guest',
      boot: demoOnly(keelDump('guest').boot),
      calls: {
        'auth.method.offered': okEnvelope({
          address: location.origin,
          methods: [
            { id: '01J8A0000000000000000000S1', kind: 'oidc', name: 'Example SSO' },
            { id: '01J8A0000000000000000000S2', kind: 'google', name: 'Google' },
            { id: '01J8A0000000000000000000S3', kind: 'microsoft', name: 'Microsoft' },
            { id: '01J8A0000000000000000000S4', kind: 'apple', name: 'Apple' },
            { id: '01J8A0000000000000000000S5', kind: 'facebook', name: 'Facebook' },
            { id: '01J8A0000000000000000000S6', kind: 'github', name: 'GitHub' },
          ],
          passkey: true,
          rememberDays: 30,
        }),
        'auth.provider.start': errorEnvelope({ code: 'forbidden', key: 'auth.error.locked' }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(
      await canvas.findByRole('button', { name: 'Continue with Example SSO' }),
    ).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Continue with GitHub' })).toBeInTheDocument();
    await expect(canvasElement.querySelectorAll('button[type="submit"]')).toHaveLength(1);
    await userEvent.click(canvas.getByRole('button', { name: 'Continue with Google' }));
    await expect(await canvas.findByRole('alert')).toBeInTheDocument();
  },
};

export const LoginKeyQuestion: Story = {
  name: 'Login key of another person',
  args: { screen: 'login' },
  decorators: [
    applicationConfig({ providers: [KEY_ROUTE] }),
    withKeel({
      boot: demoOnly(keelDump('admin').boot),
      calls: {
        'auth.key.redeem': errorEnvelope({
          code: 'conflict',
          key: AUTH_KEY_OTHER_KEY,
          params: { login: 'client@example.com', current: 'root', holder: PRINCIPAL_ID },
        }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(
      await canvas.findByRole('heading', { name: 'Sign in as client@example.com?' }),
    ).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Sign in' })).toBeEnabled();
    await expect(canvas.getByRole('button', { name: 'Stay' })).toBeEnabled();
    await waitFor(() => expect(canvas.getByRole('group')).toHaveFocus());
  },
};

export const LoginKeyRefused: Story = {
  name: 'Login key that no longer works',
  args: { screen: 'login' },
  decorators: [
    applicationConfig({ providers: [KEY_ROUTE] }),
    withKeel({
      boot: demoOnly(keelDump('admin').boot),
      calls: {
        'auth.key.redeem': errorEnvelope({ code: 'unauthenticated', key: AUTH_KEY_KEY }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(
      await canvas.findByRole('heading', { name: 'This link no longer works' }),
    ).toBeInTheDocument();
    await expect(canvas.getByRole('status')).toHaveTextContent('You are signed in as root.');
    await expect(canvas.getByRole('button', { name: 'Continue' })).toBeEnabled();
  },
};

export const Setup: Story = {
  args: { screen: 'setup' },
  decorators: [
    withKeel({
      level: 'guest',
      calls: {
        'keel.setup.admin': errorEnvelope({
          code: 'validation',
          key: 'keel.error.validation',
          fields: [{ path: 'password', key: 'auth.error.password_short', params: { min: 12 } }],
        }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(
      await canvas.findByRole('heading', { name: 'Create the first administrator' }),
    ).toBeInTheDocument();
    await userEvent.type(canvas.getByLabelText(/^Login/), 'first');
    await userEvent.type(canvas.getByLabelText(/^Password/), 'short');
    await userEvent.click(canvas.getByRole('button', { name: 'Create the administrator' }));
    await expect(await canvas.findByRole('alert')).toHaveTextContent(
      'The password must be at least 12 characters long',
    );
  },
};

export const Totp: Story = {
  args: { screen: 'login' },
  decorators: [
    withKeel({
      level: 'guest',
      calls: {
        'auth.login': okEnvelope({ state: 'totp', challenge: 'ch_01J9' }),
        'auth.totp.verify': errorEnvelope({ code: 'unauthenticated', key: 'auth.error.code' }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.type(await canvas.findByLabelText(/^Login/), 'root');
    await userEvent.type(canvas.getByLabelText(/^Password/), 'correct horse battery staple');
    await userEvent.click(canvas.getByRole('button', { name: 'Sign in' }));
    await expect(await canvas.findByLabelText(/^Code/)).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Verify' })).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Back' })).toBeInTheDocument();
  },
};

export const Tasks: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    const item = canvasElement.querySelector<HTMLElement>('phx-rail-item[data-rail="tasks"]');
    await waitFor(() => expect(item?.querySelector('.badge')).toHaveTextContent('1'));
    await userEvent.click(canvas.getByRole('button', { name: 'Tasks' }));
    const drawer = await screen.findByRole('heading', { name: 'Tasks' });
    await expect(drawer).toBeInTheDocument();
    const jobs = await screen.findAllByRole('button', { name: /Export notes/ });
    await expect(jobs).toHaveLength(JOBS.length);
    await userEvent.click(jobs[0]);
    await expect(await screen.findByRole('textbox', { name: 'Log' })).toHaveValue(
      'exported Alpha\nexported Beta',
    );
    await expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
  },
};

export const TaskTitles: Story = {
  name: 'Task titles',
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: { ...CALLS, 'task.list': pageEnvelope(TITLED_JOBS) },
      messages: TASK_MESSAGES,
      routes: routesTo('note.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    const item = canvasElement.querySelector<HTMLElement>('phx-rail-item[data-rail="tasks"]');
    await waitFor(() => expect(item?.querySelector('.badge')).toHaveTextContent('1'));
    await userEvent.click(canvas.getByRole('button', { name: 'Tasks' }));
    await expect(await screen.findByText('Restart nginx')).toBeInTheDocument();
    await expect(
      screen.getByText('Pull the image ghcr.io/example/shop-api:2.4'),
    ).toBeInTheDocument();
    await expect(screen.getByText('Action with containers')).toBeInTheDocument();
    const long = screen.getByText(/^Restart shop_checkout_worker_/);
    const row = long.closest('button') as HTMLElement;
    await expect(row.scrollWidth).toBeLessThanOrEqual(row.clientWidth);
  },
};

export const Notifications: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    const item = canvasElement.querySelector<HTMLElement>(
      'phx-rail-item[data-rail="notifications"]',
    );
    await waitFor(() => expect(item?.querySelector('.badge')).toHaveTextContent('1'));
    await expect(
      canvasElement.querySelector('phx-sidebar-item[data-func="note.list"] .badge'),
    ).toHaveTextContent('1');
    await userEvent.click(canvas.getByRole('button', { name: 'Notifications' }));
    await expect(
      await screen.findByText(`Problem ${PROBLEM_KEY} raised for ${ACCOUNT_ID}`),
    ).toBeInTheDocument();
    await expect(screen.getByRole('heading', { name: 'Open problems' })).toBeInTheDocument();
    await expect(
      document.querySelector(`[data-problems] [data-problem="${PROBLEM_KEY}"]`),
    ).toHaveTextContent('Seen 1 times');
  },
};

const HOME_CARD_CALLS = [
  'keel.widget.accounts',
  'stats.series',
  'dns.widget.zones',
  'auth.session.active',
  'note.list',
];

const HOME: HomePayload = {
  cards: [
    {
      func: 'notify.problem.list',
      title: 'notify.problem.list.title',
      target: 'notify.problem.list.title',
      state: {
        phase: 'ready',
        body: {
          kind: 'list',
          page: { data: [{ ...PROBLEM, text: PROBLEM_TEXT }], total: 1 },
          labels: {},
        },
      },
    },
    {
      func: 'keel.widget.accounts',
      title: 'keel.widget.accounts.title',
      target: 'keel.widget.accounts.title',
      state: {
        phase: 'ready',
        body: { kind: 'stat', stat: { value: 42, unit: 'count' }, points: [38, 40, 42] },
      },
    },
  ],
  badges: {},
  descriptors: [
    descriptorOf(keelDump('admin'), 'notify.problem.list'),
    descriptorOf(keelDump('admin'), 'keel.widget.accounts'),
  ],
};

export const Home: Story = {
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: Object.fromEntries(
        Object.entries(CALLS).filter(([func]) => !HOME_CARD_CALLS.includes(func)),
      ),
      home: () => of(HOME),
      routes: [
        { path: SCREEN_PATH, children: screenRoutes([]) },
        { path: '', pathMatch: 'full', component: KeelHomeComponent },
      ],
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByRole('heading', { name: 'Home' })).toBeInTheDocument();
    const side = found(canvasElement, '.side');
    const menu = found(canvasElement, 'phx-sidebar');
    await waitFor(() => expect(menu).toHaveClass('compact'));
    await expect(areasShown(canvasElement)).toEqual(['demo', 'monitor', 'system']);
    await expect(canvasElement.querySelector('phx-sidebar button.pin')).toBeNull();
    await userEvent.hover(side);
    await waitFor(() => expect(menu).toHaveClass('floating'));
    await userEvent.unhover(side);
    await waitFor(() => expect(menu).toHaveClass('compact'));
    const card = canvasElement.querySelector(
      'phx-widget-card[data-widget-func="notify.problem.list"]',
    );
    await expect(card).toHaveTextContent('Problems');
    await expect(await canvas.findByText(PROBLEM_TEXT)).toBeInTheDocument();
    await expect(canvas.getByRole('link', { name: 'Open Problems' })).toHaveAttribute(
      'href',
      `/${SCREEN_PATH}/notify.problem.list`,
    );
    const accounts = canvasElement.querySelector(
      'keel-home-stat[data-widget-func="keel.widget.accounts"]',
    );
    await waitFor(() =>
      expect(accounts?.querySelector('phx-sparkline')).toHaveAttribute('data-points', '3'),
    );
    await expect(accounts?.querySelector('[data-stat-value]')).toHaveTextContent('42');
  },
};

export const About: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    await userEvent.click(canvas.getByRole('button', { name: 'Help' }));
    await expect(
      await screen.findByRole('heading', { name: 'About this installation' }),
    ).toBeInTheDocument();
    const about = document.querySelector('keel-about');
    await expect(about?.querySelector('phx-prop-list')).toHaveTextContent(
      `Version ${KEEL_BOOT.one.keel.version} API version ${KEEL_BOOT.one.keel.api}`,
    );
    await expect(about?.querySelector('.product[data-product="demo"]')).toHaveTextContent(
      'Keel Demo',
    );
  },
};

function menuItem(root: HTMLElement, func: string): HTMLElement {
  const item = root.querySelector<HTMLElement>(`phx-sidebar-item[data-func="${func}"]`);
  if (item === null) {
    throw new Error(`no menu item ${func}`);
  }
  return item;
}

function titleLink(root: HTMLElement): HTMLElement {
  const link = root.querySelector<HTMLElement>('.body .row [data-column="title"] a');
  if (link === null) {
    throw new Error('no title link');
  }
  return link;
}

function openPages(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>('phx-tab-bar [role="tab"]')];
}

export const Workspace: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, routes: routesTo('note.list') })],
  loaders: [
    () => {
      for (const key of Object.keys(localStorage)) {
        if (key.startsWith('keel.workspace.')) {
          localStorage.removeItem(key);
        }
      }
      return Promise.resolve({});
    },
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Renew the certificates');
    await userEvent.click(titleLink(canvasElement));
    await waitFor(() => expect(openPages(canvasElement)).toHaveLength(3));
    await expect(
      canvasElement.querySelectorAll('phx-tab-bar .cluster_joined [role="tab"]'),
    ).toHaveLength(2);
    await userEvent.click(found(canvasElement, 'keel-areas a[data-area="system"]'));
    await waitFor(() => expect(groupsOf(canvasElement)).toEqual(['system']));
    await waitFor(() => expect(openPages(canvasElement)).toHaveLength(2));
    await userEvent.click(found(canvasElement, 'keel-areas a[data-area="demo"]'));
    await waitFor(() => expect(groupsOf(canvasElement)).toEqual(['demo']));
    await waitFor(() => expect(openPages(canvasElement)).toHaveLength(3));
    const another = menuItem(canvasElement, 'note.list').querySelector<HTMLElement>(
      'button.action',
    );
    if (another === null) {
      throw new Error('the menu item of the notes offers no new tab');
    }
    await userEvent.click(another);
    await waitFor(() => expect(openPages(canvasElement)).toHaveLength(4));
    await expect(openPages(canvasElement)[3]).toHaveAttribute('aria-selected', 'true');
    await expect(canvasElement.querySelector('[role="tab"] .tab__parent')).toBeNull();
  },
};

export const AreaBranches: Story = {
  name: 'Branches of an area',
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: CALLS,
      routes: routesTo('keel.principal.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    const link = (func: string): HTMLElement => found(menuItem(canvasElement, func), 'a');
    await waitFor(() => expect(link('keel.principal.list')).toHaveClass('item_active'));
    await expect(
      found(canvasElement, 'phx-sidebar-item[data-branch="access/users"] > .row > button.item'),
    ).toHaveAttribute('aria-expanded', 'true');
    await userEvent.click(link('keel.account.list'));
    await waitFor(() => expect(link('keel.account.list')).toHaveClass('item_active'));
    await expect(link('keel.principal.list')).not.toHaveClass('item_active');
  },
};

export const PhoneColumns: Story = {
  name: 'Two columns on a phone',
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: CALLS,
      routes: routesTo('keel.principal.list'),
    }),
  ],
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(groupsOf(canvasElement)).toEqual(['system']));
    const strip = found(canvasElement, 'keel-areas');
    const panel = found(canvasElement, 'phx-sidebar .panel');
    await waitFor(() =>
      expect(Math.round(panel.getBoundingClientRect().left)).toBe(
        Math.round(strip.getBoundingClientRect().right),
      ),
    );
    await expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(window.innerWidth);
  },
};

const SECURITY_CALLS: Record<string, CannedAnswer> = {
  ...CALLS,
  'auth.address.get': okEnvelope({
    principal: '01J8A0000000000000000000B1',
    value: 'root@example.com',
    verified: true,
    verifiedAt: '2026-12-24T10:00:00Z',
  }),
  'auth.identity.overview': okEnvelope({
    editable: true,
    password: { set: true, changedAt: '2026-12-24T10:00:00Z' },
    passkeys: {
      offered: true,
      items: [
        {
          id: '01J8A0000000000000000000K1',
          name: 'MacBook Pro',
          createdAt: '2026-12-25T10:00:00Z',
          usable: true,
        },
      ],
    },
    methods: [
      {
        id: '01J8A0000000000000000000G1',
        kind: 'google',
        name: 'Google',
        enabled: true,
        trusted: false,
        identity: {
          id: '01J8A0000000000000000000I1',
          label: 'admin@example.com',
          createdAt: '2026-12-24T10:00:00Z',
        },
      },
      {
        id: '01J8A0000000000000000000G2',
        kind: 'github',
        name: 'GitHub',
        enabled: true,
        trusted: false,
      },
      {
        id: '01J8A0000000000000000000G3',
        kind: 'oidc',
        name: 'Example SSO',
        enabled: true,
        trusted: false,
      },
    ],
  }),
};

function withFactor(boot: Boot): Boot {
  return boot.principal ? { ...boot, principal: { ...boot.principal, totp: true } } : boot;
}

export const Security: Story = {
  decorators: [
    applicationConfig({ providers: [provideKeelShellViews()] }),
    withKeel({
      boot: withFactor(KEEL_BOOT.one),
      calls: SECURITY_CALLS,
      routes: routesTo(TOTP_ENROLL),
    }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('admin@example.com, linked Dec 24, 2026');
    await expect(canvas.getByRole('button', { name: 'Unlink' })).toBeInTheDocument();
    await expect(canvas.getAllByRole('button', { name: 'Link' })).toHaveLength(2);
    await expect(
      canvas.getByRole('button', { name: 'Remove MacBook Pro, added Dec 25, 2026' }),
    ).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Disable' })).toBeInTheDocument();
  },
};

export const SecurityNarrow: Story = {
  decorators: [
    moduleMetadata({ imports: [KeelScreenComponent] }),
    applicationConfig({ providers: [provideKeelShellViews()] }),
    withKeel({ boot: withFactor(KEEL_BOOT.one), calls: SECURITY_CALLS }),
  ],
  render: () => ({
    template: `<div style="width: 366px"><keel-screen func="${TOTP_ENROLL}" /></div>`,
  }),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('admin@example.com, linked Dec 24, 2026');
    const rows = [...canvasElement.querySelectorAll<HTMLElement>('keel-security-row')];
    await expect(rows).toHaveLength(6);
    for (const row of rows) {
      const about = row.querySelector('.about')?.getBoundingClientRect();
      const action = row.querySelector('.action')?.getBoundingClientRect();
      const name = row.querySelector('.name')?.textContent?.trim();
      if (about === undefined || action === undefined) {
        throw new Error('a row without its text or its action');
      }
      const edge = row.getBoundingClientRect().right;
      await expect(action.right).toBeLessThanOrEqual(edge);
      await expect(about.right).toBeLessThanOrEqual(edge);
      if (name === 'Password' || name === 'GitHub') {
        await expect(action.left).toBeGreaterThanOrEqual(about.right - 1);
      }
    }
    await expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(window.innerWidth);
  },
};

async function openCrumb(canvasElement: HTMLElement): Promise<void> {
  await within(canvasElement).findByText('Renew the certificates');
  await userEvent.click(titleLink(canvasElement));
  await waitFor(() => expect(openPages(canvasElement)).toHaveLength(3));
}

function pairOf(root: HTMLElement): [HTMLElement, HTMLElement] {
  const [lead, child, ...more] = root.querySelectorAll<HTMLElement>(
    'phx-tab-bar .cluster_joined [role="tab"]',
  );
  if (lead === undefined || child === undefined || more.length > 0) {
    throw new Error('the strip holds no pair of tabs');
  }
  return [lead, child];
}

function nameOf(tab: HTMLElement): HTMLElement {
  return found(tab, '.tab__label');
}

export const LongCrumb: Story = {
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: CALLS,
      routes: routesTo('note.list'),
      messages: {
        note: {
          list: { title: 'Notes of the installation' },
          edit: { title: 'Add a site from a backup' },
        },
      },
    }),
  ],
  loaders: [
    () => {
      for (const key of Object.keys(localStorage)) {
        if (key.startsWith('keel.workspace.')) {
          localStorage.removeItem(key);
        }
      }
      return Promise.resolve({});
    },
  ],
  play: async ({ canvasElement }) => {
    await openCrumb(canvasElement);
    await waitFor(() => {
      const [lead, child] = pairOf(canvasElement);
      expect(lead.querySelector('.tab__title')).toBeNull();
      expect(lead.querySelector('.tab__icon')).not.toBeNull();
      expect(child.querySelector('.tab__icon')).toBeNull();
      expect(nameOf(child).scrollWidth).toBeLessThanOrEqual(nameOf(child).clientWidth);
    });
    await userEvent.click(pairOf(canvasElement)[0]);
    await waitFor(() => {
      for (const tab of pairOf(canvasElement)) {
        expect(nameOf(tab).scrollWidth).toBeLessThanOrEqual(nameOf(tab).clientWidth);
      }
    });
  },
};

export const CrowdedCrumb: Story = {
  decorators: LongCrumb.decorators,
  loaders: LongCrumb.loaders,
  render: () => ({ template: '<div style="max-width: 700px"><keel-layout /></div>' }),
  play: async ({ canvasElement }) => {
    await openCrumb(canvasElement);
    await waitFor(() => {
      const [, child] = pairOf(canvasElement);
      expect(nameOf(child).scrollWidth).toBeGreaterThan(nameOf(child).clientWidth);
      expect(child.getBoundingClientRect().right).toBeLessThanOrEqual(
        found(canvasElement, 'phx-tab-bar').getBoundingClientRect().right,
      );
    });
  },
};

const AUDIT_CALL = {
  id: '01J8A000000000000000000C14',
  at: '2026-09-14T09:30:00.000Z',
  requestId: 'req-7f3a2c1b',
  function: 'dns.zone.edit',
  module: 'dns',
  principalId: '01J8A0000000000000000000B1',
  principalLogin: 'root',
  via: 'http',
  ip: '203.0.113.7',
  status: 'committed',
  elapsedMs: 18,
};

const AUDIT_DETAIL = { screen: 'audit.get', params: { id: '$id' } };

function besideAudit(descriptor: Descriptor): Descriptor {
  return descriptor.name === 'audit.list'
    ? ({ ...descriptor, ui: { ...descriptor.ui, detail: AUDIT_DETAIL } } as Descriptor)
    : descriptor;
}

function auditClient(): KeelMockClient {
  const dump = keelDump('admin');
  return new KeelMockClient({
    boot: KEEL_BOOT.one,
    descriptors: dump.descriptors.map(besideAudit),
    catalogue: catalogueOf(dump),
    answers: {
      ...CALLS,
      'audit.list': pageEnvelope([AUDIT_CALL]),
      'audit.get': okEnvelope(AUDIT_CALL),
    },
  });
}

export const PanelBesideAList: Story = {
  name: 'Panel beside a list',
  decorators: [
    applicationConfig({ providers: [{ provide: KeelClient, useFactory: auditClient }] }),
    withKeel({ boot: KEEL_BOOT.one, routes: routesTo('audit.list') }),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.click(await canvas.findByText('dns.zone.edit'));
    const panel = await waitFor(() => {
      const found = canvasElement.querySelector<HTMLElement>('.layer > .panel');
      if (found === null) {
        throw new Error('the panel is not there yet');
      }
      return found;
    });
    await expect(panel).toHaveAttribute('role', 'dialog');
    await expect(panel).toHaveAttribute('aria-modal', 'true');
    await expect(await within(panel).findByText('req-7f3a2c1b')).toBeInTheDocument();
    for (const selector of ['phx-sidebar', 'phx-tab-bar', 'keel-rail']) {
      await expect(canvasElement.querySelector(selector)?.closest('[inert]')).not.toBeNull();
    }
    const zIndexOf = (selector: string): number => {
      const found = canvasElement.querySelector(selector);
      if (found === null) {
        throw new Error(`nothing at ${selector}`);
      }
      return Number(getComputedStyle(found).zIndex);
    };
    await expect(zIndexOf('.phx-layout__content')).toBeGreaterThan(
      zIndexOf('phx-layout > .sidebar'),
    );
    await waitFor(() => {
      const box = panel.getBoundingClientRect();
      const window = document.documentElement;
      expect([box.top, Math.round(box.right), Math.round(box.height)]).toEqual([
        0,
        window.clientWidth,
        window.clientHeight,
      ]);
    });
  },
};
