import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_BOOT, KeelMockClient, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, screen, userEvent, waitFor } from 'storybook/test';
import { KeelFormComponent } from './form.component';
import { buildForm, type KeelForm } from './model';

const OWNERS: Descriptor = {
  keel: 1,
  name: 'demo.account.owners',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      owner: { type: 'string', 'x-keel': { options: 'keel.account.options' } },
      also: {
        type: 'array',
        items: { type: 'string' },
        'x-keel': { options: 'keel.account.options' },
        'x-ui': { control: 'transfer' },
      },
    },
  },
  result: { type: 'object' },
  ui: { title: 'demo.account.owners.title', submit: 'demo.account.owners.submit' },
};

const MESSAGES = {
  demo: {
    account: {
      owners: { title: 'Owners', submit: 'Save' },
      owner: 'Owner',
      also: 'Also held by',
    },
  },
  keel: { account: { kind: { reseller: 'Reseller', user: 'User' } } },
};

const ACCOUNTS: Envelope = {
  ok: true,
  data: {
    data: [
      { value: 'a1', label: 'Acme', hint: 'reseller' },
      { value: 'a2', label: 'Jane Doe', hint: 'user' },
    ],
    more: false,
  },
  meta: { requestId: 'r' },
};

function ownersForm(): KeelForm {
  const client = new KeelMockClient({
    catalogue: { lang: 'en', messages: {} },
    answers: { 'keel.account.options': ACCOUNTS },
  });
  return buildForm(OWNERS, { client });
}

const meta: Meta = {
  title: 'Forms/Choice of an account',
  decorators: [
    moduleMetadata({ imports: [KeelFormComponent] }),
    withKeel({ boot: KEEL_BOOT.one, messages: MESSAGES }),
  ],
  parameters: { layout: 'padded' },
};

export default meta;
type Story = StoryObj;

export const KindUnderTheName: Story = {
  name: 'The kind of an account under its name, in words',
  parameters: { a11y: { config: { rules: [{ id: 'label', enabled: false }] } } },
  render: () => ({ props: { form: ownersForm() }, template: '<keel-form [form]="form" />' }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('.side__hint')).toHaveLength(2));
    await expectHints(canvasElement.querySelectorAll('.side__hint'));
    const trigger = canvasElement.querySelector<HTMLElement>('phx-select [role="combobox"]');
    if (trigger === null) {
      throw new Error('no select of one account');
    }
    await userEvent.click(trigger);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
    await expectHints(document.querySelectorAll('.option__hint'));
  },
};

async function expectHints(hints: NodeListOf<Element>): Promise<void> {
  await expect([...hints].map((hint) => hint.textContent?.trim())).toEqual(['Reseller', 'User']);
  for (const hint of hints) {
    await expect(getComputedStyle(hint).fontSize).toBe('14px');
  }
}
