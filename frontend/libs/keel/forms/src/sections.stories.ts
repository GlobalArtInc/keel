import type { Descriptor, Expr } from '@globalart/keel/meta';
import { KEEL_BOOT, KeelMockClient, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, waitFor } from 'storybook/test';
import { KeelFormComponent } from './form.component';
import { buildForm, type KeelForm } from './model';

const UNNAMED_CONTROLS = {
  config: {
    rules: [
      { id: 'label', enabled: false },
      { id: 'label-title-only', enabled: false },
      { id: 'button-name', enabled: false },
    ],
  },
};

const NEW_MODE: Expr = { eq: ['$mode', 'create'] };

const LIMIT_NAMES = [
  'sites',
  'databases',
  'database_users',
  'ftp_accounts',
  'mail_domains',
  'mailboxes',
  'dns_zones',
];

const LIMIT_PROPERTIES = Object.fromEntries(
  LIMIT_NAMES.map((name) => [
    name,
    {
      type: ['integer', 'null'],
      minimum: 0,
      'x-ui': { helpFrom: `${name}_note`, placeholder: 'demo.user.limits.unlimited' },
    },
  ]),
);

const USER_NEW: Descriptor = {
  keel: 1,
  name: 'demo.user.new',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      login: { type: 'string', minLength: 1, 'x-ui': { help: 'demo.user.login.help' } },
      name: { type: 'string', 'x-ui': { placeholder: 'demo.user.name.placeholder' } },
      email: {
        type: 'string',
        'x-ui': { help: 'demo.user.email.help', placeholder: 'demo.user.email.placeholder' },
      },
      home: { type: 'string', 'x-ui': { helpFrom: 'home_note' } },
      comment: { type: 'string', 'x-ui': { control: 'textarea' } },
      password: {
        type: 'string',
        'x-keel': { secret: true },
        'x-ui': { generate: true, help: 'demo.user.password.help' },
      },
      mail_link: {
        type: 'boolean',
        'x-ui': {
          control: 'checkbox',
          caption: 'demo.user.mail_link.caption',
          help: 'demo.user.mail_link.help',
        },
      },
      ...LIMIT_PROPERTIES,
      shell: {
        type: 'boolean',
        'x-ui': {
          control: 'checkbox',
          caption: 'demo.user.shell.caption',
          help: 'demo.user.shell.help',
        },
      },
      certificates: {
        type: 'boolean',
        'x-ui': { control: 'checkbox', caption: 'demo.user.certificates.caption' },
      },
      tokens: {
        type: 'boolean',
        'x-ui': { control: 'checkbox', caption: 'demo.user.tokens.caption' },
      },
    },
    required: ['login', 'password'],
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.user.new.title',
    submit: 'demo.user.new.submit',
    pages: [
      { id: 'main', fields: ['login', 'name', 'email', 'home', 'comment'] },
      { id: 'password', fields: ['password', 'mail_link'] },
      { id: 'limits', fields: LIMIT_NAMES, hint: 'demo.user.limits.hint' },
      { id: 'access', fields: ['shell', 'certificates', 'tokens'] },
    ],
    fields: { home: { readonly_if: NEW_MODE } },
  },
};

const USER_MESSAGES = {
  demo: {
    user: {
      new: { title: 'New user', submit: 'Create' },
      page: { main: 'Main', password: 'Password', limits: 'Limits', access: 'Access' },
      login: 'Login',
      'login.help':
        'Signs in to the panel and names the system user; lowercase letters, digits, _ and -, up to 32',
      name: 'Name',
      'name.placeholder': 'Shown in lists',
      email: 'Email',
      'email.placeholder': 'For password reset links',
      'email.help': 'Set by an administrator, it counts as confirmed',
      home: 'Home',
      comment: 'Comment',
      password: 'Password',
      'password.help': 'Generated; copy it now, the panel shows it only once',
      mail_link: 'Mail a link',
      'mail_link.caption': 'Mail a link to set the password instead',
      'mail_link.help': 'Sends a link valid for 60 minutes to the email above',
      limits: {
        hint: '∞ removes the limit',
        unlimited: 'Unlimited',
      },
      sites: 'Sites',
      databases: 'Databases',
      database_users: 'Database users',
      ftp_accounts: 'FTP accounts',
      mail_domains: 'Mail domains',
      mailboxes: 'Mailboxes',
      dns_zones: 'DNS zones',
      shell: 'Shell',
      'shell.caption': 'Allow SSH sign-in with bash',
      'shell.help': 'Otherwise the system user has nologin',
      certificates: 'Certificates',
      'certificates.caption': 'May issue and upload certificates',
      tokens: 'API tokens',
      'tokens.caption': 'May create API tokens',
    },
  },
};

const SERVER_ADD: Descriptor = {
  keel: 1,
  name: 'demo.server.add',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      name: { type: 'string', minLength: 1, 'x-ui': { help: 'demo.server.name.help' } },
      engine: {
        type: 'string',
        enum: ['postgresql', 'mariadb'],
        default: 'postgresql',
        'x-ui': { control: 'switcher' },
      },
      address: { type: 'string', minLength: 1, 'x-ui': { help: 'demo.server.address.help' } },
      port: { type: 'integer', default: 5432 },
      login: { type: 'string', minLength: 1, 'x-ui': { help: 'demo.server.login.help' } },
      password: {
        type: 'string',
        'x-keel': { secret: true },
        'x-ui': { help: 'demo.server.password.help' },
      },
      maintenance: { type: 'string', 'x-ui': { help: 'demo.server.maintenance.help' } },
      tls: {
        type: 'string',
        enum: ['verify', 'own_ca', 'off'],
        default: 'verify',
        'x-ui': { control: 'switcher', help: 'demo.server.tls.help' },
      },
    },
    required: ['name', 'address', 'login', 'password'],
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.server.add.title',
    submit: 'demo.server.add.submit',
    submit_icon: 'plug',
    pages: [
      {
        id: 'connection',
        fields: ['name', 'engine', 'address', 'port', 'login', 'password', 'maintenance'],
      },
      {
        id: 'encryption',
        fields: ['tls'],
        note_after: [
          {
            text: 'demo.server.tls.warning',
            tone: 'warning',
            show_if: { eq: ['tls', 'off'] },
          },
        ],
      },
      {
        id: 'server',
        fields: [],
        note: {
          text: 'demo.server.setup.text',
          command: "CREATE ROLE keel_panel LOGIN CREATEDB CREATEROLE PASSWORD '…';",
        },
      },
    ],
  },
};

const SERVER_MESSAGES = {
  demo: {
    server: {
      add: { title: 'Add a database server', submit: 'Check and save' },
      page: { connection: 'Connection', encryption: 'Encryption', server: 'On the server' },
      name: 'Name',
      'name.help': 'Shown in the lists',
      engine: 'Type',
      'engine.postgresql': 'PostgreSQL',
      'engine.mariadb': 'MariaDB',
      address: 'Address',
      'address.help': 'Host name or IP address',
      port: 'Port',
      login: 'Login',
      'login.help': 'A login for the panel, not a superuser',
      password: 'Password',
      'password.help': 'Stored encrypted, never shown again',
      maintenance: 'Maintenance database',
      'maintenance.help': 'The panel connects here to create and list databases',
      tls: 'TLS',
      'tls.help': 'Off is accepted only for private, loopback and link-local addresses',
      'tls.verify': 'Verify',
      'tls.own_ca': 'Own CA',
      'tls.off': 'Off',
      'tls.warning':
        'Without TLS the password of the login and the data cross the network in the clear.',
      setup: {
        text: 'The panel connects from 10.152.10.161. Create its login on the server once, as a superuser:',
      },
    },
  },
};

function userForm(): KeelForm {
  return buildForm(USER_NEW, {
    client: new KeelMockClient(),
    values: {
      login: 'test',
      home: '/var/www/test',
      home_note: 'Follows the login; sites go to /var/www/test/<domain>',
      password: 'kV7r-p2Qx-9mTz-LwE4',
      sites: 10,
      sites_note: 'Default 10',
      databases: null,
      database_users: null,
      ftp_accounts: 10,
      ftp_accounts_note: 'Default 10',
      mail_domains: 10,
      mail_domains_note: 'Default 10',
      mailboxes: 10,
      mailboxes_note: 'Default 10',
      dns_zones: 10,
      dns_zones_note: 'Default 10',
      certificates: true,
    },
  });
}

function serverForm(tls: string): KeelForm {
  return buildForm(SERVER_ADD, {
    client: new KeelMockClient(),
    values: {
      name: 'prod1-postgres',
      address: '10.152.10.181',
      port: 5432,
      login: 'keel_panel',
      password: 'secret-password',
      maintenance: 'postgres',
      tls,
    },
  });
}

const meta: Meta = {
  title: 'Forms/Sections',
  decorators: [moduleMetadata({ imports: [KeelFormComponent] })],
  parameters: { layout: 'padded', a11y: UNNAMED_CONTROLS },
};

export default meta;
type Story = StoryObj;

export const UserNew: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, messages: USER_MESSAGES })],
  render: () => ({
    props: { form: userForm() },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-form-section')).toHaveLength(4));
    const titles = [...canvasElement.querySelectorAll('phx-form-section .title')].map((title) =>
      title.textContent?.trim(),
    );
    await expect(titles).toEqual(['Main', 'Password', 'Limits', 'Access']);
    await expect(canvasElement.querySelector('phx-form-section .hint')?.textContent).toBe(
      '∞ removes the limit',
    );
    await expect(canvasElement.querySelectorAll('phx-checkbox')).toHaveLength(4);
    await expect(canvasElement.querySelector('button.save')?.textContent?.trim()).toBe('Create');
    await expect(canvasElement.querySelector('button.cancel')?.textContent?.trim()).toBe('Cancel');
  },
};

export const UserNewFolds: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, messages: USER_MESSAGES })],
  render: () => ({
    props: { form: userForm() },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-form-section')).toHaveLength(4));
    const head = canvasElement.querySelector<HTMLElement>('phx-form-section .header');
    if (head === null) {
      throw new Error('no section head');
    }
    await userEvent.click(head);
    await expect(head.getAttribute('aria-expanded')).toBe('false');
    await userEvent.click(head);
    await expect(head.getAttribute('aria-expanded')).toBe('true');
  },
};

export const ServerNew: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, messages: SERVER_MESSAGES })],
  render: () => ({
    props: { form: serverForm('off') },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-form-section')).toHaveLength(3));
    await expect(canvasElement.querySelector('keel-note[data-tone=warning]')).not.toBeNull();
    await expect(
      canvasElement.querySelector('keel-note[data-tone=info] .note__code'),
    ).not.toBeNull();
    await expect(canvasElement.querySelector('button.save')?.textContent?.trim()).toBe(
      'Check and save',
    );
  },
};

export const ServerNewVerified: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, messages: SERVER_MESSAGES })],
  render: () => ({
    props: { form: serverForm('verify') },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-form-section')).toHaveLength(3));
    await expect(canvasElement.querySelector('keel-note[data-tone=warning]')).toBeNull();
  },
};
