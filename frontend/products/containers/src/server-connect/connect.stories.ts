import { okEnvelope, withKeel } from '@globalart/keel/testing';
import type { Envelope } from '@globalart/keel/meta';
import type { Meta, StoryObj } from '@storybook/angular';
import en from '../../../../../products/containers/crates/containers-servers/i18n/en.json';
import { NODE_GET, POLL_MS, SERVER_CREATE, SERVER_REJECT } from './connect';
import { ContainersServerConnectComponent } from './connect.component';
import { ANSWERED_CARD, INVITATION, LAPSED_CARD, WAITING_CARD } from './connect.fixtures';

const meta: Meta<ContainersServerConnectComponent> = {
  title: 'Containers/Connect a server',
  component: ContainersServerConnectComponent,
};

export default meta;
type Story = StoryObj<ContainersServerConnectComponent>;

function answered(calls: Record<string, Envelope> = {}) {
  return [
    withKeel({
      messages: en,
      calls: {
        [SERVER_CREATE]: okEnvelope(INVITATION),
        [NODE_GET]: okEnvelope(WAITING_CARD),
        ...calls,
      },
    }),
  ];
}

function after(milliseconds: number): Promise<void> {
  return new Promise((done) => setTimeout(done, milliseconds));
}

async function invite(root: HTMLElement): Promise<void> {
  await after(50);
  const input = root.querySelector<HTMLInputElement>('[data-field="name"] input');
  if (input !== null) {
    input.value = 'build-1';
    input.dispatchEvent(new Event('input', { bubbles: true }));
  }
  await after(50);
  root.querySelector<HTMLElement>('.create')?.click();
  await after(50);
}

async function polled(root: HTMLElement): Promise<void> {
  await invite(root);
  await after(POLL_MS);
}

export const Name: Story = { decorators: answered() };

export const Waiting: Story = {
  decorators: answered(),
  play: ({ canvasElement }) => invite(canvasElement),
};

export const Answered: Story = {
  decorators: answered({ [NODE_GET]: okEnvelope(ANSWERED_CARD) }),
  play: ({ canvasElement }) => polled(canvasElement),
};

export const Expired: Story = {
  decorators: answered({ [NODE_GET]: okEnvelope(LAPSED_CARD) }),
  play: ({ canvasElement }) => polled(canvasElement),
};

export const Rejected: Story = {
  decorators: answered({
    [NODE_GET]: okEnvelope(ANSWERED_CARD),
    [SERVER_REJECT]: okEnvelope({ id: INVITATION.id, removed: true }),
  }),
  play: async ({ canvasElement }) => {
    await polled(canvasElement);
    canvasElement.querySelector<HTMLElement>('.reject')?.click();
    await after(50);
  },
};
