import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_BOOT, KeelMockClient, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, waitFor } from 'storybook/test';
import { applyCallError } from './errors';
import { KeelFormComponent } from './form.component';
import { buildForm, type KeelForm } from './model';

const box = (caption: string, ui: Record<string, unknown> = {}) => ({
  type: 'boolean',
  'x-ui': { control: 'checkbox', caption, ...ui },
});

const RIGHTS: Descriptor = {
  keel: 1,
  name: 'demo.account.rights',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      read: box('demo.account.right.read'),
      write: box('demo.account.right.write', { beside: 'read' }),
      change: box('demo.account.right.change', { beside: 'read' }),
    },
  },
  result: { type: 'object' },
  ui: { title: 'demo.account.rights.title', submit: 'demo.account.rights.submit' },
};

const GRANT: Descriptor = {
  ...RIGHTS,
  name: 'demo.account.grant',
  params: {
    type: 'object',
    properties: {
      databases: {
        type: 'array',
        items: { type: 'string' },
        'x-keel': { options: 'demo.account.databases' },
        'x-ui': { control: 'select', help: 'demo.account.databases.help' },
      },
    },
  },
  ui: { title: 'demo.account.grant.title', submit: 'demo.account.rights.submit' },
};

const MESSAGES = {
  demo: {
    account: {
      read: 'Access',
      right: { read: 'R Read', write: 'W Write', change: 'Ch Change structure' },
      databases: 'Databases',
      'databases.help': 'The login sees these databases and no other',
      error: { refused: 'This server does not allow to change the structure' },
      rights: { title: 'Rights of a login', submit: 'Save' },
      grant: { title: 'Databases of a login' },
    },
  },
};

const DATABASES: Envelope = {
  ok: true,
  data: {
    data: [
      { value: 'db1', label: 'wfs' },
      { value: 'db2', label: 'translator' },
      { value: 'db3', label: 'temporal_persistence' },
    ],
    more: false,
  },
  meta: { requestId: 'r' },
};

function rightsForm(): KeelForm {
  const form = buildForm(RIGHTS, { values: { read: true, write: true, change: true } });
  applyCallError(form, {
    code: 'validation',
    key: 'demo.account.error.refused',
    fields: [{ path: 'change', key: 'demo.account.error.refused' }],
  });
  return form;
}

function grantForm(): KeelForm {
  return buildForm(GRANT, {
    values: { databases: ['db1', 'db3', 'released_by_hand'] },
    client: new KeelMockClient({ answers: { 'demo.account.databases': DATABASES } }),
  });
}

const meta: Meta = {
  title: 'Forms/Rows of checkboxes and choices of several',
  decorators: [
    moduleMetadata({ imports: [KeelFormComponent] }),
    withKeel({ boot: KEEL_BOOT.one, messages: MESSAGES }),
  ],
  parameters: { layout: 'padded' },
};

export default meta;
type Story = StoryObj;

export const ThreeRightsInARow: Story = {
  name: 'Three checkboxes in a row, one refused by the server',
  render: () => ({ props: { form: rightsForm() }, template: '<keel-form [form]="form" />' }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-checkbox')).toHaveLength(3));
    await expect(canvasElement.querySelectorAll('phx-form-row')).toHaveLength(1);
    await expect(canvasElement.querySelector('phx-field-error')?.textContent).toContain(
      'does not allow',
    );
  },
};

export const ChoiceOfSeveral: Story = {
  name: 'A choice of several with labels and an unknown value',
  parameters: { a11y: { config: { rules: [{ id: 'label', enabled: false }] } } },
  render: () => ({ props: { form: grantForm() }, template: '<keel-form [form]="form" />' }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('phx-chip')).toHaveLength(3));
    await expect(
      [...canvasElement.querySelectorAll('phx-chip')].map((chip) => chip.textContent?.trim()),
    ).toEqual(['wfs', 'temporal_persistence', 'released_by_hand']);
  },
};
