import type { CallOptions, UploadFiles } from '@globalart/keel/client';
import type { Choices, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  ACCOUNT_ID,
  KEEL_BOOT,
  KeelMockClient,
  descriptorOf,
  keelDump,
  errorEnvelope,
  okEnvelope,
  withKeel,
  type CannedAnswer,
} from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, type Observable } from 'rxjs';
import { expect, userEvent, waitFor } from 'storybook/test';
import { KeelFormComponent } from './form.component';
import { buildForm, type KeelForm } from './model';

const ACCOUNTS: Choices = {
  data: [
    { value: ACCOUNT_ID, label: 'Root account' },
    { value: '01J8A0000000000000000000A2', label: 'Acme Ltd' },
  ],
  more: false,
};

const CALLS: Record<string, CannedAnswer> = {
  'keel.account.options': okEnvelope(ACCOUNTS),
};

const CERTIFICATES: Choices = {
  data: [
    { value: 'site.pem', label: 'site.pem' },
    { value: 'mail.pem', label: 'mail.pem' },
    { value: 'new.pem', label: 'new.pem' },
  ],
  more: false,
};

const CERTIFICATE_UPLOAD: Descriptor = {
  keel: 1,
  name: 'demo.certificate.upload',
  module: 'demo',
  kind: 'upload',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      name: { type: 'string' },
      file: {
        type: 'string',
        'x-keel': { file: { maxBytes: 65536, types: ['application/x-pem-file', 'text/plain'] } },
        'x-ui': { control: 'file' },
      },
    },
    required: ['name', 'file'],
  },
  result: { type: 'object', properties: { name: { type: 'string' } }, required: ['name'] },
  ui: { title: 'demo.certificate.upload.title', pages: [{ id: 'main', fields: ['name', 'file'] }] },
};

const CERTIFICATE_FORM: Descriptor = {
  keel: 1,
  name: 'demo.certificate.use',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      pick: {
        type: 'string',
        'x-keel': { options: 'demo.certificate.options', upload: 'demo.certificate.upload' },
      },
    },
    required: ['pick'],
  },
  result: { type: 'object' },
  ui: { title: 'demo.certificate.use.title', pages: [{ id: 'main', fields: ['pick'] }] },
};

const DATABASE_ACCESS: Descriptor = {
  keel: 1,
  name: 'demo.database.user.edit',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      access: {
        type: 'array',
        items: { $ref: '#/$defs/Grant' },
        default: [],
        'x-keel': { options: 'demo.database.options' },
        'x-ui': { control: 'matrix', help: 'demo.database.user.access.help' },
      },
    },
    $defs: {
      Grant: {
        type: 'object',
        properties: {
          database: { type: 'string', 'x-ui': { key: true } },
          read: { type: 'boolean' },
          write: { type: 'boolean', 'x-ui': { implies: ['read'] } },
          change: { type: 'boolean', 'x-ui': { implies: ['read', 'write'] } },
        },
        required: ['database', 'read', 'write', 'change'],
      },
    },
  },
  result: { type: 'object' },
  ui: { title: 'demo.database.user.edit.title', pages: [{ id: 'main', fields: ['access'] }] },
};

const LIMITS_FORM: Descriptor = {
  keel: 1,
  name: 'demo.limits.edit',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      sites: {
        type: ['integer', 'null'],
        minimum: 0,
        'x-ui': { helpFrom: 'sitesNote', help: 'demo.limits.sites.hint' },
      },
      databases: { type: ['integer', 'null'], minimum: 0, 'x-ui': { helpFrom: 'databasesNote' } },
      comment: { type: 'string', maxLength: 200, 'x-ui': { control: 'textarea' } },
    },
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.limits.edit.title',
    read: 'demo.limits.get',
    pages: [{ id: 'main', fields: ['sites', 'databases', 'comment'] }],
  },
};

const LIMITS_MESSAGES = {
  demo: {
    limits: {
      sites: 'Sites',
      'sites.hint': 'The limit of the plan',
      databases: 'Databases',
      comment: 'Comment',
      edit: { title: 'Limits' },
    },
  },
};

const DATABASES: Choices = {
  data: [
    {
      value: 'temporal_persistence',
      label: 'temporal_persistence',
      hint: 'owned by this login',
      locked: ['change'],
    },
    { value: 'metrics', label: 'metrics', hint: 'created by the panel, owner role metrics_owner' },
    { value: 'wfs', label: 'wfs', hint: 'owned by globalart', locked: ['change'] },
    { value: 'statusdeck', label: 'statusdeck', hint: 'owned by globalart', locked: ['change'] },
    { value: 'atlas', label: 'atlas', hint: 'owned by globalart', locked: ['change'] },
    { value: 'core', label: 'core', hint: 'owned by globalart', locked: ['change'] },
  ],
  more: false,
};

const DATABASE_MESSAGES = {
  demo: {
    database: {
      user: {
        access: 'Access',
        'access.title': 'Database on main-postgres',
        'access.read': 'R',
        'access.read.full': 'Can read tables',
        'access.write': 'W',
        'access.write.full': 'Can insert, update and delete rows',
        'access.change': 'Ch',
        'access.change.full': 'Can create and change tables',
        'access.help':
          'R reads tables, W also inserts, updates and deletes rows, Ch also creates and changes tables.',
        edit: { title: 'Database user' },
      },
    },
  },
};

const MIN_SELECT_WIDTH = 200;

async function chooseCertificate(root: HTMLElement): Promise<void> {
  await waitFor(() => expect(root.querySelector('.upload button[aria-disabled]')).toBeNull());
  const input = root.querySelector<HTMLInputElement>('.upload__input');
  if (input === null) {
    throw new Error('no file input');
  }
  await userEvent.upload(input, new File(['pem'], 'new.pem', { type: 'text/plain' }));
}

function selectOf(root: HTMLElement): HTMLElement {
  const select = root.querySelector<HTMLElement>('phx-select');
  if (select === null) {
    throw new Error('no select');
  }
  return select;
}

const CERTIFICATE_MESSAGES = {
  demo: {
    certificate: {
      pick: 'Certificate',
      use: { title: 'Use a certificate' },
      upload: { title: 'Upload a certificate' },
    },
  },
};

class StalledUploads extends KeelMockClient {
  override upload<T = unknown>(
    func: string,
    params: unknown,
    files: UploadFiles,
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    this.uploads.push({ func, params, files, options });
    return NEVER;
  }
}

const REFUSAL = errorEnvelope({
  code: 'validation',
  key: 'keel.error.validation',
  fields: [{ path: 'file', key: 'keel.error.file_too_large', params: { limit: 65536 } }],
});

function certificateForm(
  descriptor: Descriptor,
  calls: Record<string, CannedAnswer> = CERTIFICATE_CALLS,
  stalled = false,
): KeelForm {
  const fixtures = { descriptors: [CERTIFICATE_UPLOAD], answers: calls };
  return buildForm(descriptor, {
    values: { pick: 'site.pem' },
    client: stalled ? new StalledUploads(fixtures) : new KeelMockClient(fixtures),
  });
}

const CERTIFICATE_CALLS: Record<string, CannedAnswer> = {
  'demo.certificate.options': okEnvelope(CERTIFICATES),
  'demo.certificate.upload': okEnvelope({ name: 'new.pem' }),
};

const ROW_GAP = '28px';
const MIN_ROW_GAP = 20;
const MIN_HEAD_OFFSET = 4;
const CONTROL_MAX = 640;
const TEXTAREA_MIN = 68;
const WIDTH_TOLERANCE = 4;

function rowsOf(page: HTMLElement): HTMLElement[] {
  return [...page.querySelectorAll<HTMLElement>(':scope > keel-field')];
}

function controlOf(field: HTMLElement): HTMLElement {
  const control = field.querySelector<HTMLElement>('.cell__control');
  if (control === null) {
    throw new Error('no control');
  }
  return control;
}

const meta: Meta = {
  title: 'Forms/Form',
  decorators: [moduleMetadata({ imports: [KeelFormComponent] })],
  parameters: { layout: 'padded' },
  render: () => ({
    props: {
      form: buildForm(descriptorOf(keelDump('admin'), 'dns.template.create'), {
        values: {
          records: [{ type: 'A', name: 'www', value: '192.0.2.10', ttl: 3600 }],
        },
      }),
    },
    template: '<div style="width: 1200px"><keel-form [form]="form" /></div>',
  }),
};

export default meta;
type Story = StoryObj;

function sectionPage(root: HTMLElement): HTMLElement {
  const page = root.querySelector<HTMLElement>('phx-form-section keel-page');
  if (page === null) {
    throw new Error('no section page');
  }
  return page;
}

export const SectionsLayout: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS })],
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(sectionPage(canvasElement)).toBeTruthy());
    await expect(canvasElement.querySelector('phx-tab-group')).toBeNull();
    const sections = canvasElement.querySelectorAll('phx-form-section');
    await expect(sections.length).toBeGreaterThanOrEqual(1);
    const page = sectionPage(canvasElement);
    const style = getComputedStyle(page);
    await expect(style.display).toBe('flex');
    await expect(style.rowGap).toBe(ROW_GAP);

    const [first, second] = rowsOf(page);
    if (first === undefined || second === undefined) {
      throw new Error('the first page has fewer than two rows');
    }
    const gap = second.getBoundingClientRect().top - first.getBoundingClientRect().bottom;
    await expect(gap).toBeGreaterThanOrEqual(MIN_ROW_GAP);

    const head = canvasElement.querySelector<HTMLElement>('phx-form-section .header');
    const offset =
      first.getBoundingClientRect().top - (head?.getBoundingClientRect().bottom ?? Infinity);
    await expect(offset).toBeGreaterThanOrEqual(MIN_HEAD_OFFSET);

    const sheet = canvasElement.querySelector<HTMLElement>('phx-form-sheet');
    if (sheet === null) {
      throw new Error('no form sheet');
    }
    await expect(sheet.getBoundingClientRect().width).toBeGreaterThan(CONTROL_MAX);
    const simple = controlOf(first);
    const wide = controlOf(second);
    await expect(simple.getBoundingClientRect().width).toBeLessThanOrEqual(
      CONTROL_MAX + WIDTH_TOLERANCE,
    );
    await expect(wide.getBoundingClientRect().width).toBeGreaterThan(CONTROL_MAX);

    const rows = (): number => canvasElement.querySelectorAll('phx-list-field .body .row').length;
    await expect(rows()).toBe(1);
    const add = canvasElement.querySelector<HTMLButtonElement>('phx-list-field button.add');
    if (add === null) {
      throw new Error('no add button');
    }
    await userEvent.click(add);
    await waitFor(() => expect(rows()).toBe(2));
  },
};

export const DatetimeField: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS })],
  render: () => ({
    props: { form: buildForm(descriptorOf(keelDump('admin'), 'auth.token.create')) },
    template: '<div style="width: 1200px"><keel-form [form]="form" /></div>',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('phx-datetime-field')).not.toBeNull());
  },
};

export const MatrixRights: Story = {
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: { 'demo.database.options': okEnvelope(DATABASES) },
      messages: DATABASE_MESSAGES,
    }),
  ],
  render: () => ({
    props: {
      form: buildForm(DATABASE_ACCESS, {
        client: new KeelMockClient({
          answers: { 'demo.database.options': okEnvelope(DATABASES) },
        }),
        values: {
          access: [
            { database: 'temporal_persistence', read: true, write: true, change: true },
            { database: 'metrics', read: true, write: true, change: true },
            { database: 'wfs', read: true, write: false, change: false },
            { database: 'statusdeck', read: true, write: true, change: false },
          ],
        },
      }),
    },
    template: '<div style="max-width: 1100px"><keel-form [form]="form" /></div>',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('keel-matrix .row')).toHaveLength(6));
    const write = canvasElement.querySelector<HTMLInputElement>(
      'input[aria-label="atlas, Can insert, update and delete rows"]',
    );
    write?.click();
    await waitFor(() =>
      expect(
        canvasElement.querySelector<HTMLInputElement>('input[aria-label="atlas, Can read tables"]')
          ?.checked,
      ).toBe(true),
    );
  },
};

export const MultilineAndHelpFromData: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: LIMITS_MESSAGES })],
  render: () => ({
    props: {
      form: buildForm(LIMITS_FORM, {
        values: {
          sites: 10,
          sitesNote: 'Default 10',
          databases: 3,
          databasesNote: 'In use: 3',
          comment: 'Raised for the launch week.\nBack to the plan on January 10.',
        },
      }),
    },
    template: '<div style="max-width: 900px"><keel-form [form]="form" /></div>',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('phx-input textarea')).not.toBeNull());
    const textarea = canvasElement.querySelector<HTMLTextAreaElement>('phx-input textarea');
    await expect(textarea?.rows).toBe(3);
    await waitFor(() =>
      expect(canvasElement.querySelector('.help')?.textContent).toBe('Default 10'),
    );
    await expect(canvasElement.querySelector('phx-field-hint')).toBeNull();
    await expect(textarea?.getBoundingClientRect().height).toBeGreaterThanOrEqual(TEXTAREA_MIN);
  },
};

const HELP_FORM: Descriptor = {
  keel: 1,
  name: 'demo.account.create',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      login: { type: 'string', minLength: 1, 'x-ui': { help: 'demo.account.login.help' } },
      name: { type: 'string' },
      email: { type: 'string', 'x-ui': { help: 'demo.account.email.help' } },
      comment: {
        type: 'string',
        'x-ui': { control: 'textarea', help: 'demo.account.comment.help' },
      },
      note: { type: 'string', 'x-ui': { control: 'textarea' } },
      password: {
        type: 'string',
        'x-keel': { secret: true },
        'x-ui': { generate: true, help: 'demo.account.password.help' },
      },
      mail_link: { type: 'boolean', 'x-ui': { help: 'demo.account.mail_link.help' } },
    },
    required: ['login', 'password'],
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.account.create.title',
    pages: [
      {
        id: 'main',
        fields: ['login', 'name', 'email', 'comment', 'note', 'password', 'mail_link'],
      },
    ],
  },
};

const HELP_MESSAGES = {
  demo: {
    account: {
      login: 'Login',
      'login.help':
        'Signs in to the panel and names the system user; lowercase letters, digits, _ and -, up to 32',
      name: 'Name',
      email: 'Email',
      'email.help': 'Set by an administrator, it counts as confirmed',
      comment: 'Comment',
      'comment.help':
        'Shown to administrators only. Describe why the account exists, who asked for it and when it should be reviewed or removed; the text is kept with the account and never sent to the user.',
      note: 'Note',
      password: 'Password',
      'password.help': 'Generated; copy it now, the panel shows it only once',
      mail_link: 'Mail a link',
      'mail_link.help': 'Sends a link valid for 60 minutes to the email above',
      create: { title: 'New user' },
    },
  },
};

const HELP_WIDE = 880;

function helpForm(): KeelForm {
  return buildForm(HELP_FORM, {
    values: { login: '', email: '', note: 'One line', password: 'kV7r-p2Qx-9mTz-LwE4' },
  });
}

function helpOf(root: HTMLElement, name: string): HTMLElement {
  const help = root.querySelector<HTMLElement>(`[data-field="${name}"] .help`);
  if (help === null) {
    throw new Error(`no help of ${name}`);
  }
  return help;
}

export const HelpBesideTheControl: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: HELP_MESSAGES })],
  render: () => ({
    props: { form: helpForm() },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('keel-field .help')).not.toBeNull());
    await expect(canvasElement.querySelector('phx-field-hint')).toBeNull();
    const wide = canvasElement.querySelector<HTMLElement>('keel-page')?.clientWidth ?? 0;
    const login = canvasElement.querySelector<HTMLElement>('[data-field="login"] .cell__control');
    const help = helpOf(canvasElement, 'login');
    const input = canvasElement.querySelector<HTMLElement>('[data-field="login"] phx-input input');
    await expect(input?.getAttribute('aria-describedby')).toBe(help.id);
    if (wide >= HELP_WIDE) {
      await expect(help.getBoundingClientRect().left).toBeGreaterThan(
        login?.getBoundingClientRect().right ?? 0,
      );
    } else {
      await expect(help.getBoundingClientRect().top).toBeGreaterThanOrEqual(
        login?.getBoundingClientRect().bottom ?? 0,
      );
    }
    const plain = canvasElement.querySelector<HTMLElement>('[data-field="name"] .cell__control');
    await expect(plain?.getBoundingClientRect().width).toBeCloseTo(
      login?.getBoundingClientRect().width ?? 0,
      0,
    );
    await expect(plain?.getBoundingClientRect().right).toBeCloseTo(
      login?.getBoundingClientRect().right ?? 0,
      0,
    );
    for (const name of ['comment', 'note']) {
      const area = canvasElement.querySelector<HTMLElement>(`[data-field="${name}"] textarea`);
      await expect(area?.getBoundingClientRect().height).toBeGreaterThanOrEqual(TEXTAREA_MIN);
    }
    const name = canvasElement.querySelector<HTMLInputElement>('[data-field="name"] input');
    name?.focus();
    input?.focus();
    input?.blur();
    await waitFor(() =>
      expect(
        canvasElement.querySelector('[data-field="login"] phx-field-error')?.textContent,
      ).toContain('This field is required'),
    );
    await waitFor(() => {
      const current = canvasElement.querySelector('[data-field="login"] phx-input input');
      const ids = current?.getAttribute('aria-describedby')?.split(' ') ?? [];
      expect(ids).toContain(helpOf(canvasElement, 'login').id);
      expect(ids).toHaveLength(2);
    });
  },
};

export const HelpUnderTheControl: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: HELP_MESSAGES })],
  render: () => ({
    props: { form: helpForm() },
    template: '<div style="width: 480px"><keel-form [form]="form" /></div>',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('keel-field .help')).not.toBeNull());
    const control = canvasElement.querySelector<HTMLElement>('[data-field="email"] .cell__control');
    const help = helpOf(canvasElement, 'email');
    await expect(help.getBoundingClientRect().top).toBeGreaterThanOrEqual(
      control?.getBoundingClientRect().bottom ?? 0,
    );
    await expect(help.getBoundingClientRect().left).toBeCloseTo(
      control?.getBoundingClientRect().left ?? 0,
      0,
    );
  },
};

export const OrdinarySelect: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: CERTIFICATE_MESSAGES })],
  render: () => ({
    props: {
      form: certificateForm({
        ...CERTIFICATE_FORM,
        params: {
          type: 'object',
          properties: {
            pick: { type: 'string', 'x-keel': { options: 'demo.certificate.options' } },
          },
          required: ['pick'],
        },
      }),
    },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(selectOf(canvasElement)).toBeTruthy());
    await expect(canvasElement.querySelector('.upload')).toBeNull();
    await expect(selectOf(canvasElement).getBoundingClientRect().width).toBeGreaterThan(
      MIN_SELECT_WIDTH,
    );
  },
};

export const UploadBesideSelect: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: CERTIFICATE_MESSAGES })],
  render: () => ({
    props: { form: certificateForm(CERTIFICATE_FORM) },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => {
      const button = canvasElement.querySelector<HTMLButtonElement>('.upload button');
      expect(button?.textContent?.trim()).toBe('Upload a file');
      expect(button?.getAttribute('aria-disabled')).toBeNull();
    });
    await expect(selectOf(canvasElement).getBoundingClientRect().width).toBeGreaterThan(
      MIN_SELECT_WIDTH,
    );
  },
};

export const UploadRunning: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: CERTIFICATE_MESSAGES })],
  render: () => ({
    props: { form: certificateForm(CERTIFICATE_FORM, CERTIFICATE_CALLS, true) },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await chooseCertificate(canvasElement);
    await waitFor(() =>
      expect(canvasElement.querySelector('.upload button')?.getAttribute('aria-busy')).toBe('true'),
    );
    await expect(canvasElement.querySelector('.upload__status')?.textContent).toContain(
      'Uploading the file new.pem',
    );
  },
};

export const UploadRefused: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: CERTIFICATE_MESSAGES })],
  render: () => ({
    props: {
      form: certificateForm(CERTIFICATE_FORM, {
        ...CERTIFICATE_CALLS,
        'demo.certificate.upload': REFUSAL,
      }),
    },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await chooseCertificate(canvasElement);
    await waitFor(() => expect(canvasElement.textContent).toContain('The file is above 65536'));
  },
};

export const UploadDone: Story = {
  decorators: [withKeel({ boot: KEEL_BOOT.one, calls: CALLS, messages: CERTIFICATE_MESSAGES })],
  render: () => ({
    props: { form: certificateForm(CERTIFICATE_FORM) },
    template: '<keel-form [form]="form" />',
  }),
  play: async ({ canvasElement }) => {
    await chooseCertificate(canvasElement);
    await waitFor(() =>
      expect(canvasElement.querySelector('.upload__status')?.textContent).toContain(
        'The file new.pem is uploaded',
      ),
    );
  },
};

const RECORD_FORM: Descriptor = {
  keel: 1,
  name: 'demo.record.create',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'user' },
  params: {
    type: 'object',
    properties: {
      type: { type: 'string', enum: ['A', 'TXT'] },
      value: {
        type: 'string',
        'x-keel': {
          checkBy: { field: 'type', cases: { A: 'ipv4' } },
          optionsBy: { field: 'type', cases: { A: 'demo.address.options' } },
        },
      },
    },
  },
  result: { type: 'object' },
  ui: { title: 'demo.record.create.title' },
};

const RECORD_MESSAGES = {
  demo: {
    record: {
      create: { title: 'New record' },
      type: 'Type',
      'type.A': 'A',
      'type.TXT': 'TXT',
      value: 'Value',
      'value.hint.A': 'An IPv4 address',
    },
  },
  keel: { form: { choices: 'Show the suggestions' } },
};

const ADDRESSES: Choices = {
  data: [
    { value: '192.0.2.10', label: '192.0.2.10', hint: 'eth0' },
    { value: '198.51.100.7', label: '198.51.100.7', hint: 'eth1' },
  ],
  more: false,
};

function addressStory(value: string, play: Story['play']): Story {
  return {
    decorators: [withKeel({ boot: KEEL_BOOT.one, messages: RECORD_MESSAGES })],
    render: () => ({
      props: {
        form: buildForm(RECORD_FORM, {
          values: { type: 'A', value },
          client: new KeelMockClient({
            answers: { 'demo.address.options': okEnvelope(ADDRESSES) },
          }),
        }),
      },
      template: '<keel-form [form]="form" />',
    }),
    play,
  };
}

async function openAddresses(canvasElement: HTMLElement): Promise<void> {
  await waitFor(() =>
    expect(canvasElement.querySelector('keel-typed-field button.toggle')).not.toBeNull(),
  );
  await userEvent.click(canvasElement.querySelector('keel-typed-field button.toggle') as Element);
  await waitFor(() => expect(document.body.querySelectorAll('[role=option]')).toHaveLength(2));
}

export const AddressOfARecord: Story = addressStory('192.0.2.10', async ({ canvasElement }) => {
  await waitFor(() =>
    expect(canvasElement.querySelector<HTMLInputElement>('keel-typed-field input')?.value).toBe(
      '192.0.2.10',
    ),
  );
  await expect(canvasElement.querySelectorAll('phx-select .trigger')).toHaveLength(1);
  await expect(canvasElement.textContent).toContain('An IPv4 address');
});

export const AddressListOpen: Story = addressStory('192.0.2.10', async ({ canvasElement }) => {
  await openAddresses(canvasElement);
  await expect(document.body.querySelector('[aria-selected=true]')?.textContent).toContain('eth0');
});

export const OwnAddress: Story = addressStory('203.0.113.7', async ({ canvasElement }) => {
  await openAddresses(canvasElement);
  await expect(document.body.querySelector('[aria-selected=true]')).toBeNull();
});
