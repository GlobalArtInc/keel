import { KeelClient } from '@globalart/keel/client';
import type { Descriptor, Messages } from '@globalart/keel/meta';
import {
  KeelMockClient,
  catalogueOf,
  keelDump,
  mergeMessages,
  okEnvelope,
  withKeel,
  type KeelDecorator,
} from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, waitFor, within } from 'storybook/test';
import { KeelScreenComponent } from '../screen';

interface ListArgs {
  func: string;
  params: Record<string, unknown> | null;
}

const FUNC = 'story.record.list';

const MESSAGES: Messages = {
  story: {
    record: {
      list: { title: 'DNS records' },
      empty: 'No records yet',
      anyType: 'any',
      column: { name: 'Name', type: 'Type', value: 'Value', ttl: 'TTL', owner: 'Owner' },
      action: { delete: 'Delete' },
    },
    method: {
      list: { title: 'Sign-in methods' },
      never: 'Never',
      column: { name: 'Method', state: 'State', linked: 'Linked', lastSignIn: 'Last sign-in' },
      action: { enable: 'Turn on' },
    },
    custom: {
      list: { title: 'Certificates' },
      column: { name: 'Name', namespace: 'Namespace', createdAt: 'Age' },
    },
    program: {
      list: { title: 'Components' },
      column: { name: 'Component', state: 'State', covers: 'Covers' },
    },
    workload: {
      list: { title: 'Workloads' },
      column: { name: 'Name', address: 'Address', external: 'External', image: 'Image' },
    },
  },
};

const HUES = { A: 1, AAAA: 2, CNAME: 3, MX: 4, TXT: 5, NS: 6, SRV: 7, CAA: 8, SOA: 9 };

const DESCRIPTOR: Descriptor = {
  keel: 1,
  name: FUNC,
  module: 'story',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  params: true,
  result: true,
  ui: {
    title: 'story.record.list.title',
    columns: [
      {
        key: 'name',
        type: 'link',
        primary: true,
        to: { screen: 'story.record.edit', params: { id: '$id' } },
        links: [{ when: { eq: ['fixed', true] } }],
      },
      { key: 'type', type: 'tag', hues: HUES },
      { key: 'value', type: 'text' },
      { key: 'ttl', type: 'number' },
    ],
    actions: [{ id: 'delete', role: 'delete', function: 'story.record.delete', confirm: true }],
    row_actions: ['delete'],
    fixed_if: { eq: ['fixed', true] },
    empty: { title: 'story.record.empty' },
  },
};

const PINNED: Descriptor = {
  ...DESCRIPTOR,
  ui: {
    title: 'story.record.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      {
        key: 'type',
        type: 'tag',
        hues: HUES,
        filter: { options: Object.keys(HUES) },
        pinned: 'story.record.anyType',
      },
      { key: 'value', type: 'text' },
    ],
  },
};

function row(id: string, name: string, type: string, value: string, fixed = false) {
  return { id, name, type, value, ttl: 300, fixed };
}

const RECORDS = [
  row('ns:0', 'webhooks.live', 'NS', 'ns1.globalart.dev', true),
  row('ns:1', 'webhooks.live', 'NS', 'ns2.globalart.dev', true),
  row('r1', 'webhooks.live', 'A', '203.0.113.84'),
  row('r2', 'webhooks.live', 'AAAA', '2001:db8::84'),
  row('r3', 'docs', 'CNAME', 'globalartinc.github.io'),
  row('r4', 'webhooks.live', 'MX', '10 mail.globalart.dev'),
  row('r5', 'webhooks.live', 'TXT', 'v=spf1 -all'),
  row('r6', '_sip._tcp', 'SRV', '10 5 5060 sip.globalart.dev'),
  row('r7', 'webhooks.live', 'CAA', '0 issue "letsencrypt.org"'),
  row('r8', 'webhooks.live', 'SOA', 'ns1.globalart.dev tech.globalart.dev 2026122401'),
  row('r9', '_tlsa', 'TLSA', '3 1 1 abcdef'),
];

const PROGRAMS_FUNC = 'story.program.list';

const PROGRAMS: Descriptor = {
  ...DESCRIPTOR,
  name: PROGRAMS_FUNC,
  ui: {
    title: 'story.program.list.title',
    columns: [
      {
        key: 'name',
        type: 'text',
        primary: true,
        icon_from: 'icon',
        nested_from: 'program',
      },
      { key: 'state', type: 'status', map: { on: 'success', off: 'neutral' } },
      { key: 'covers', type: 'text' },
    ],
  },
};

function component(id: string, icon: string, name: string, state: string, covers: string) {
  return { id, icon, name, state, covers, program: false };
}

function program(id: string, name: string, state: string, covers: string) {
  return { id, icon: null, name, state, covers, program: true };
}

const PROGRAM_ROWS = [
  component('web', 'globe', 'Web server', 'on', 'Sites, Certificates'),
  program('nginx', 'nginx', 'on', 'Serves the sites'),
  program('php', 'PHP 8.4', 'on', 'Runs the scripts of the sites'),
  component('files', 'folder', 'Files', 'on', 'Files'),
  component('ftp', 'upload', 'FTP server', 'off', 'FTP accounts'),
  program('vsftpd', 'vsftpd', 'off', 'Serves the FTP accounts'),
];

const METHODS_FUNC = 'story.method.list';

const METHODS: Descriptor = {
  ...DESCRIPTOR,
  name: METHODS_FUNC,
  ui: {
    title: 'story.method.list.title',
    columns: [
      {
        key: 'name',
        type: 'link',
        primary: true,
        icon_from: 'icon',
        to: { screen: 'story.method.edit', params: { id: '$id' } },
        links: [{ when: { truthy: 'builtin' } }],
      },
      { key: 'state', type: 'status', map: { on: 'success', off: 'neutral' } },
      { key: 'linked', type: 'number' },
      { key: 'lastSignIn', type: 'datetime', empty_text: 'story.method.never' },
    ],
    actions: [
      { id: 'create', role: 'new', screen: 'story.method.create' },
      {
        id: 'enable',
        role: 'button',
        function: 'story.method.enable',
        icon: 'power',
        params: { id: '$id' },
        hidden_if: { ne: ['state', 'off'] },
        row_only: true,
      },
    ],
    row_actions: ['enable'],
  },
};

function method(id: string, icon: string, name: string, state: string, last: string | null) {
  const builtin = id === 'password' || id === 'passkey';
  return { id, icon, name, state, linked: last === null ? 0 : 2, lastSignIn: last, builtin };
}

const METHOD_ROWS = [
  method('password', 'lock', 'Password', 'on', '2026-12-25T09:49:00Z'),
  method('passkey', 'passkey', 'Passkeys', 'on', '2026-12-25T09:12:00Z'),
  method('staff', 'key-round', 'Staff SSO', 'on', '2026-12-25T08:30:00Z'),
  method('google', 'google', 'Google', 'on', '2026-12-24T18:02:00Z'),
  method('facebook', 'facebook', 'Facebook', 'off', null),
];

const WORKLOADS_FUNC = 'story.workload.list';

const WORKLOADS: Descriptor = {
  ...DESCRIPTOR,
  name: WORKLOADS_FUNC,
  ui: {
    title: 'story.workload.list.title',
    columns: [
      {
        key: 'name',
        type: 'link',
        primary: true,
        to: { screen: 'story.workload.get', params: { id: '$id' } },
      },
      { key: 'address', type: 'text' },
      { key: 'external', type: 'text' },
      { key: 'image', type: 'text' },
    ],
  },
};

function workload(id: string, name: string, address: string, external: string, image: string) {
  return { id, name, address, external, image };
}

const WORKLOAD_ROWS = [
  workload(
    'w1',
    'ingress-nginx-controller-admission-webhook',
    '10.96.214.187',
    '192.168.100.200',
    '…/ingress-nginx/controller:v1.11.2@sha256:d5f8217feeac',
  ),
  workload(
    'w2',
    'checkout',
    '10.96.0.10',
    '203.0.113.84',
    '…/shop/checkout-service-with-a-long-name:1.4.2',
  ),
  workload('w3', 'redis', '10.96.33.7', '', 'redis:7.4'),
];

function workloadRows(): KeelDecorator {
  return withStoryList(
    okEnvelope({ data: WORKLOAD_ROWS, total: WORKLOAD_ROWS.length, totals: null }),
    WORKLOADS,
  );
}

function longNameRow(id: string, name: string) {
  return { id, name, type: 'A', value: '203.0.113.84', ttl: 300, owner: 'shop' };
}

const LONG_NAME_ROWS = [
  longNameRow(
    'l0',
    'shop-monitoring-stack-alertmanager-with-a-very-long-name-for-the-second-region-0',
  ),
  longNameRow(
    'l1',
    'shop-monitoring-stack-alertmanager-with-a-very-long-name-for-the-second-region-1',
  ),
  longNameRow(
    'l2',
    'shop-monitoring-stack-alertmanager-with-a-very-long-name-for-the-second-region-2',
  ),
];

const LONG_NAMES: Descriptor = {
  ...DESCRIPTOR,
  ui: {
    title: 'story.record.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'type', type: 'tag', hues: HUES },
      { key: 'value', type: 'text' },
      { key: 'ttl', type: 'number' },
      { key: 'owner', type: 'text' },
    ],
    actions: [{ id: 'delete', role: 'delete', function: 'story.record.delete', confirm: true }],
    row_actions: ['delete'],
  },
};

function clippingAncestor(node: HTMLElement): HTMLElement {
  let element: HTMLElement | null = node;
  while (element !== null && getComputedStyle(element).textOverflow !== 'ellipsis') {
    element = element.parentElement;
  }
  return element ?? node;
}

function withStoryList(answer: unknown, descriptor: Descriptor = DESCRIPTOR): KeelDecorator {
  return (story) => {
    const dump = keelDump('admin');
    const base = catalogueOf(dump);
    const client = new KeelMockClient({
      boot: dump.boot,
      descriptors: [...dump.descriptors, descriptor],
      catalogue: { lang: base.lang, messages: mergeMessages(base.messages, MESSAGES) },
      answers: { [descriptor.name]: answer as never },
    });
    const rendered = withKeel()(story);
    return {
      ...rendered,
      applicationConfig: {
        ...rendered.applicationConfig,
        providers: [
          ...(rendered.applicationConfig?.providers ?? []),
          { provide: KeelClient, useValue: client },
        ],
      },
    };
  };
}

const CUSTOM_FUNC = 'story.custom.list';

const CUSTOM: Descriptor = {
  ...DESCRIPTOR,
  name: CUSTOM_FUNC,
  ui: {
    title: 'story.custom.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'namespace', type: 'text' },
      { key: 'createdAt', type: 'datetime', relative: true },
    ],
  },
};

function certificate(id: string, name: string, ready: boolean, issuer: string) {
  return {
    id,
    name,
    namespace: 'shop',
    createdAt: '2026-12-01T10:00:00Z',
    c0: ready,
    c1: issuer,
    c2: 3,
  };
}

const CERTIFICATE_ROWS = [
  certificate('c1', 'checkout-tls', true, 'letsencrypt-production'),
  certificate('c2', 'docs-tls', false, ''),
];

function broughtColumns(): KeelDecorator {
  return withStoryList(
    okEnvelope({
      data: CERTIFICATE_ROWS,
      total: CERTIFICATE_ROWS.length,
      totals: null,
      columns: {
        before: 'createdAt',
        items: [
          { key: 'c0', label: 'Ready', type: 'boolean', hidden: false },
          { key: 'c1', label: 'Issuer', type: 'text', hidden: false },
          { key: 'c2', label: 'Renewals', type: 'number', hidden: true },
        ],
      },
    }),
    CUSTOM,
  );
}

const meta: Meta<ListArgs> = {
  title: 'Renderer/List capabilities',
  decorators: [moduleMetadata({ imports: [KeelScreenComponent] })],
  parameters: { layout: 'padded' },
  argTypes: { func: { control: false }, params: { control: 'object' } },
  args: { func: FUNC, params: null },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" [params]="params" />',
  }),
};

export default meta;
type Story = StoryObj<ListArgs>;

export const TagsFixedRowsHeadingAndNotes: Story = {
  name: 'Tags of every hue, fixed rows, heading and notes',
  decorators: [
    withStoryList(
      okEnvelope({
        data: RECORDS,
        total: RECORDS.length,
        totals: null,
        heading: 'DNS records: webhooks.live',
        notes: [
          'This zone comes from keel-panel.globalart.hu.',
          'Serial here: 2026122401, up to date',
        ],
      }),
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('DNS records: webhooks.live')).toBeInTheDocument();
    const tags = [...canvasElement.querySelectorAll<HTMLElement>('.tag')];
    await expect(tags.map((tag) => tag.getAttribute('data-hue'))).toEqual(
      expect.arrayContaining(['1', '2', '3', '4', '5', '6', '7', '8', '9', '10']),
    );
    await expect(canvasElement.querySelectorAll('[data-fixed]')).toHaveLength(2);
    await expect(canvas.getByText(/This zone comes from/)).toBeInTheDocument();
  },
};

export const EmptyWithNotes: Story = {
  name: 'Empty list with notes under the title',
  parameters: { a11y: { config: { rules: [{ id: 'heading-order', enabled: false }] } } },
  decorators: [
    withStoryList(
      okEnvelope({
        data: [],
        total: 0,
        totals: null,
        notes: [
          'Linked to keel-panel, last checked at 2026-12-24 03:16.',
          'Zones created there appear here within a minute.',
        ],
      }),
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('No records yet')).toBeInTheDocument();
    await expect(canvas.getByText(/Zones created there appear here/)).toBeInTheDocument();
  },
};

export const IconsEmptyWordsAndRowActions: Story = {
  name: 'Icons, a word for an empty value and actions of the row menu only',
  args: { func: METHODS_FUNC },
  decorators: [
    withStoryList(
      okEnvelope({ data: METHOD_ROWS, total: METHOD_ROWS.length, totals: null }),
      METHODS,
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('Never')).toBeInTheDocument();
    await expect(canvasElement.querySelectorAll('keel-method-icon')).toHaveLength(
      METHOD_ROWS.length,
    );
    await expect(canvas.queryByRole('button', { name: 'Turn on' })).toBeNull();
  },
};

export const NestedRows: Story = {
  name: 'Rows nested under the rows they belong to',
  args: { func: PROGRAMS_FUNC },
  decorators: [
    withStoryList(
      okEnvelope({ data: PROGRAM_ROWS, total: PROGRAM_ROWS.length, totals: null }),
      PROGRAMS,
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('nginx')).toBeInTheDocument();
    await expect(canvasElement.querySelectorAll('.dressed_nested')).toHaveLength(3);
    await expect(canvasElement.querySelectorAll('.dressed_parent')).toHaveLength(3);
    await expect(canvasElement.querySelectorAll('keel-method-icon')).toHaveLength(3);
  },
};

export const NoticeInThePlaceOfTheTable: Story = {
  name: 'A notice in the place of the table',
  decorators: [
    withStoryList(
      okEnvelope({
        data: [],
        total: 0,
        totals: null,
        notice: {
          tone: 'warning',
          title: 'The name server does not answer',
          text: 'Start it on the server, then refresh the list.',
          command: 'systemctl start named',
          open: { label: 'Edit the server', screen: 'story.record.edit' },
        },
      }),
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('The name server does not answer')).toBeInTheDocument();
    await expect(canvas.getByText('systemctl start named')).toBeInTheDocument();
    await expect(canvas.getByRole('button', { name: 'Edit the server' })).toBeInTheDocument();
    await expect(canvasElement.querySelector('phx-data-table')).not.toBeVisible();
  },
};

export const PinnedFilter: Story = {
  name: 'A filter that stays in sight',
  decorators: [
    withStoryList(okEnvelope({ data: RECORDS, total: RECORDS.length, totals: null }), PINNED),
  ],
  play: async ({ canvasElement }) => {
    const pill = await within(canvasElement).findByRole('button', { name: /Type:\s?any/ });
    pill.focus();
    await userEvent.keyboard('{Enter}');
    await expect(
      await within(document.body).findByRole('dialog', { name: 'Type' }),
    ).toBeInTheDocument();
    await userEvent.keyboard('{Escape}');
    await expect(pill).toHaveFocus();
  },
};

export const LongNamesAddressesAndImages: Story = {
  name: 'Long names, addresses and images at 1440',
  args: { func: WORKLOADS_FUNC },
  globals: { viewport: { value: 'desktop' } },
  parameters: {
    viewport: {
      options: { desktop: { name: 'Desktop', styles: { width: '1440px', height: '900px' } } },
    },
  },
  decorators: [workloadRows()],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    const name = await canvas.findByRole('link', {
      name: 'ingress-nginx-controller-admission-webhook',
    });
    await expect(name).toHaveAttribute('href', expect.stringContaining('story.workload.get?id=w1'));
    for (const address of ['10.96.214.187', '192.168.100.200']) {
      const cell = canvas.getByText(address);
      await expect(cell.scrollWidth).toBeLessThanOrEqual(cell.clientWidth);
    }
  },
};

export const LongNamesAddressesAndImagesOnAPhone: Story = {
  name: 'Long names, addresses and images at 390',
  args: { func: WORKLOADS_FUNC },
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
  decorators: [workloadRows()],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(
      await canvas.findByText('ingress-nginx-controller-admission-webhook'),
    ).toBeInTheDocument();
  },
};

const SCROLLED_FUNC = 'story.scrolled.list';

const SCROLLED: Descriptor = {
  ...DESCRIPTOR,
  name: SCROLLED_FUNC,
  ui: { ...WORKLOADS.ui!, search: ['name'], paging: 'scroll' },
};

const SCROLLED_ROWS = Array.from({ length: 300 }, (_, index) => ({
  id: `s${index + 1}`,
  name: `worker-${index + 1}`,
  address: `10.96.0.${(index % 250) + 1}`,
  external: '',
  image: 'registry.example.com/worker:1.4',
}));

function scrolledRows(): KeelDecorator {
  const pageOf = (count: number) =>
    okEnvelope({ data: SCROLLED_ROWS.slice(0, count), total: SCROLLED_ROWS.length, totals: null });
  return withStoryList([pageOf(200), pageOf(300)], SCROLLED);
}

async function readByScrolling(canvasElement: HTMLElement): Promise<void> {
  const canvas = within(canvasElement);
  const last = await canvas.findByText('worker-200');
  const search = canvas.getByRole('searchbox');
  await expect(search).toBeVisible();
  await expect(canvasElement.querySelector('phx-pagination')).toBeNull();
  await userEvent.keyboard('/');
  await expect(search).toHaveFocus();
  await expect(search).toHaveValue('');
  last.scrollIntoView();
  await waitFor(() => expect(canvas.getByText('worker-300')).toBeInTheDocument(), {
    timeout: 5000,
  });
}

export const LongNamesFit: Story = {
  name: 'Long names fit the place at 820',
  globals: { viewport: { value: 'desktop' } },
  parameters: {
    viewport: {
      options: { desktop: { name: 'Desktop', styles: { width: '820px', height: '900px' } } },
    },
  },
  decorators: [
    withStoryList(
      okEnvelope({ data: LONG_NAME_ROWS, total: LONG_NAME_ROWS.length, totals: null }),
      LONG_NAMES,
    ),
  ],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    const name = await canvas.findByText(
      'shop-monitoring-stack-alertmanager-with-a-very-long-name-for-the-second-region-0',
    );
    const clipped = clippingAncestor(name);
    await expect(clipped.scrollWidth).toBeGreaterThan(clipped.clientWidth);
    for (const label of ['Name', 'Type', 'Value', 'TTL', 'Owner']) {
      await expect(canvas.getByText(label)).toBeVisible();
    }
    const scroll = canvasElement.querySelector<HTMLElement>('phx-list-table .scroll');
    const head = canvasElement.querySelector<HTMLElement>('phx-list-table .cell_actions');
    if (scroll === null || head === null) {
      throw new Error('the table or the actions cell of its head is not there');
    }
    await expect(scroll.scrollWidth - scroll.clientWidth).toBeLessThanOrEqual(1);
    const buttons = [...head.querySelectorAll<HTMLElement>('button')];
    await expect(buttons).toHaveLength(2);
    for (const button of buttons) {
      await expect(button.getBoundingClientRect().right).toBeLessThanOrEqual(
        scroll.getBoundingClientRect().right + 1,
      );
    }
  },
};

export const ReadByScrolling: Story = {
  name: 'Read by scrolling at 1440',
  args: { func: SCROLLED_FUNC },
  globals: { viewport: { value: 'desktop' } },
  parameters: {
    viewport: {
      options: { desktop: { name: 'Desktop', styles: { width: '1440px', height: '900px' } } },
    },
  },
  decorators: [scrolledRows()],
  play: async ({ canvasElement }) => readByScrolling(canvasElement),
};

export const ReadByScrollingOnAPhone: Story = {
  name: 'Read by scrolling at 390',
  args: { func: SCROLLED_FUNC },
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
  decorators: [scrolledRows()],
  play: async ({ canvasElement }) => readByScrolling(canvasElement),
};

export const ColumnsBroughtByThePage: Story = {
  name: 'Columns brought by the page at 1440',
  args: { func: CUSTOM_FUNC },
  globals: { viewport: { value: 'desktop' } },
  parameters: {
    viewport: {
      options: { desktop: { name: 'Desktop', styles: { width: '1440px', height: '900px' } } },
    },
  },
  decorators: [broughtColumns()],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('letsencrypt-production')).toBeInTheDocument();
    const headers = [
      ...canvasElement.querySelectorAll<HTMLElement>('[role="columnheader"][data-column]'),
    ].map((header) => header.dataset['column']);
    await expect(headers).toEqual(['name', 'namespace', 'c0', 'c1', 'createdAt']);
  },
};

export const ColumnsBroughtByThePageOnAPhone: Story = {
  name: 'Columns brought by the page at 390',
  args: { func: CUSTOM_FUNC },
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
  decorators: [broughtColumns()],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByText('checkout-tls')).toBeInTheDocument();
    await expect(canvas.queryByText('Renewals')).toBeNull();
  },
};
