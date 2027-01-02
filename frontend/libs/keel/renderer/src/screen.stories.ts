import { KeelCallError, KeelClient } from '@globalart/keel/client';
import type { CallError, Descriptor, LogLine, Messages } from '@globalart/keel/meta';
import { keelStoryClient, withKeel } from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from, of, throwError } from 'rxjs';
import { expect, within } from 'storybook/test';
import { KeelScreenComponent } from './screen';

const REFUSAL: CallError = {
  code: 'forbidden',
  key: 'keel.error.component_off',
  params: { component: 'hosting.site', name: 'Web server' },
};

const COMPONENTS: Descriptor = {
  keel: 1,
  name: 'keel.component.list',
  module: 'keel',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  params: { type: 'object' },
  result: { type: 'object' },
};

const MESSAGES: Messages = {
  keel: {
    error: { component_off: '{name} is turned off on this server. Ask the administrator.' },
    screen: {
      component_off: '{name} is turned off',
      component_off_open: 'Open Components',
      component_off_text: 'Its sections are hidden. What is already on this server keeps working.',
    },
  },
};

function turnedOff(openable: boolean): KeelClient {
  const client = keelStoryClient({ messages: MESSAGES });
  client.descriptor = () => throwError(() => new KeelCallError(REFUSAL));
  client.descriptors = () => of(openable ? [COMPONENTS] : []);
  return client;
}

function refusing(openable: boolean) {
  return [
    applicationConfig({
      providers: [{ provide: KeelClient, useFactory: () => turnedOff(openable) }],
    }),
    withKeel({ messages: MESSAGES }),
  ];
}

const LOG_LINES: LogLine[] = [
  { at: '2026-12-25T10:00:00Z', level: 'info', text: 'the panel is listening' },
  { at: '2026-12-25T10:00:02Z', level: 'warn', text: 'the last backup is older than a day' },
  { at: '2026-12-25T10:00:05Z', level: 'error', text: 'the mail relay refused the connection' },
];

function following(): KeelClient {
  const client = keelStoryClient();
  client.stream = () => concat(from(LOG_LINES), NEVER);
  return client;
}

const meta: Meta = {
  title: 'Renderer/Screen',
  decorators: [moduleMetadata({ imports: [KeelScreenComponent] })],
  parameters: { layout: 'padded' },
  render: () => ({ template: '<keel-screen func="hosting.site.list" />' }),
};

export default meta;
type Story = StoryObj;

export const TurnedOff: Story = {
  decorators: refusing(true),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByRole('heading', { name: 'Web server is turned off' });
    await expect(canvas.getByRole('button', { name: 'Open Components' })).toBeInTheDocument();
  },
};

export const TurnedOffWithoutAccess: Story = {
  name: 'Turned off without access',
  decorators: refusing(false),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await canvas.findByText('Web server is turned off on this server. Ask the administrator.');
    await expect(canvas.queryByRole('button')).not.toBeInTheDocument();
  },
};

export const Log: Story = {
  render: () => ({ template: '<keel-screen func="keel.logs.stream" />' }),
  decorators: [
    applicationConfig({ providers: [{ provide: KeelClient, useFactory: following }] }),
    withKeel(),
  ],
  play: async ({ canvasElement }) => {
    await within(canvasElement).findByText('the mail relay refused the connection');
  },
};
