import { KeelClient } from '@globalart/keel/client';
import { KeelScreenComponent } from '@globalart/keel/renderer';
import {
  KeelMockClient,
  catalogueOf,
  keelDump,
  mergeMessages,
  okEnvelope,
  withKeel,
  type CannedAnswer,
  type KeelDecorator,
} from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, within } from 'storybook/test';
import { provideKeelShellViews } from '../views';
import { METHOD_CHECK, METHOD_CREATE, METHOD_GET, METHOD_NEW, METHOD_UPDATE } from './method';
import { METHOD_SAMPLE_MESSAGES, methodSample } from './method.sample';

interface MethodArgs {
  func: string;
  params: Record<string, unknown> | null;
}

const ID = '01j8a0000000000000000000a1';
const REDIRECT = `https://panel.example.com/auth/callback/${ID}`;

const CALLS: Record<string, CannedAnswer> = {
  'keel.account.options': okEnvelope({ data: [], more: false }),
  [METHOD_NEW]: okEnvelope({ id: ID, redirect: REDIRECT }),
  [METHOD_CHECK]: okEnvelope({ client: 'accepted', groups: 'declared' }),
  [METHOD_GET]: okEnvelope({
    id: ID,
    kind: 'oidc',
    name: 'Staff SSO',
    enabled: true,
    state: 'on',
    issuer: 'https://sso.example.com/realms/staff',
    clientId: 'panel',
    audience: 'group',
    group: 'admins',
    createLogin: false,
    factor: 'trust',
    redirect: REDIRECT,
    hasSecret: true,
  }),
};

function withMethods(calls: Record<string, CannedAnswer>): KeelDecorator {
  return (story) => {
    const dump = keelDump('admin');
    const base = catalogueOf(dump);
    const client = new KeelMockClient({
      boot: dump.boot,
      descriptors: [methodSample(METHOD_CREATE), methodSample(METHOD_UPDATE), ...dump.descriptors],
      catalogue: {
        lang: base.lang,
        messages: mergeMessages(base.messages, METHOD_SAMPLE_MESSAGES),
      },
      answers: calls,
    });
    const rendered = withKeel()(story);
    return {
      ...rendered,
      applicationConfig: {
        ...rendered.applicationConfig,
        providers: [
          ...(rendered.applicationConfig?.providers ?? []),
          provideKeelShellViews(),
          { provide: KeelClient, useValue: client },
        ],
      },
    };
  };
}

const meta: Meta<MethodArgs> = {
  title: 'Shell/Sign-in method',
  decorators: [moduleMetadata({ imports: [KeelScreenComponent] })],
  parameters: { layout: 'padded' },
  argTypes: { func: { control: false }, params: { control: 'object' } },
  args: { func: METHOD_CREATE, params: {} },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" [params]="params" />',
  }),
};

export default meta;
type Story = StoryObj<MethodArgs>;

export const Add: Story = {
  decorators: [withMethods(CALLS)],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await expect(await canvas.findByRole('radio', { name: 'OpenID Connect' })).toBeChecked();
    await userEvent.click(canvas.getByRole('radio', { name: 'GitHub' }));
    await expect(canvas.getByRole('radio', { name: 'GitHub' })).toBeChecked();
    await userEvent.click(canvas.getByRole('radio', { name: 'OpenID Connect' }));
  },
};

export const Edit: Story = {
  args: { func: METHOD_UPDATE, params: { id: ID } },
  decorators: [withMethods(CALLS)],
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.click(await canvas.findByRole('button', { name: 'Check the connection' }));
    await expect(
      await canvas.findByText('The provider accepts the client and its secret'),
    ).toBeInTheDocument();
  },
};

export const AddNarrow: Story = {
  decorators: [withMethods(CALLS)],
  render: (args) => ({
    props: args,
    template: '<div style="width: 358px"><keel-screen [func]="func" [params]="params" /></div>',
  }),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByRole('radio', { name: 'OpenID Connect' });
    await expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(window.innerWidth);
  },
};
