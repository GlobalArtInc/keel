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
import { expect, userEvent, within } from 'storybook/test';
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
      column: { name: 'Name', type: 'Type', value: 'Value', ttl: 'TTL' },
      action: { delete: 'Delete' },
    },
    method: {
      list: { title: 'Sign-in methods' },
      never: 'Never',
      column: { name: 'Method', state: 'State', linked: 'Linked', lastSignIn: 'Last sign-in' },
      action: { enable: 'Turn on' },
    },
    program: {
      list: { title: 'Components' },
      column: { name: 'Component', state: 'State', covers: 'Covers' },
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
  row('r1', 'webhooks.live', 'A', '89.235.182.84'),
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
    await within(canvasElement).findAllByText('webhooks.live');
    await expect(canvasElement.querySelector('.pins')).toHaveTextContent('Type: any');
    const pill = within(canvasElement).getByRole('button', { name: /Type: any/ });
    pill.focus();
    await userEvent.keyboard('{Enter}');
    await expect(
      await within(document.body).findByRole('dialog', { name: 'Type' }),
    ).toBeInTheDocument();
    await userEvent.keyboard('{Escape}');
    await expect(pill).toHaveFocus();
  },
};
