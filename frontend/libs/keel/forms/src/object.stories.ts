import {
  KEEL_BOOT,
  KeelMockClient,
  descriptorOf,
  keelDump,
  withKeel,
} from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, waitFor } from 'storybook/test';
import { KeelFormComponent } from './form.component';
import { buildForm } from './model';

const MESSAGES = {
  notify: {
    channel: {
      'email.host': 'Mail server',
      'email.port': 'Port',
      'email.security': 'Encryption',
      'email.security.none': 'None',
      'email.security.starttls': 'STARTTLS',
      'email.security.tls': 'TLS',
      'email.username': 'Login',
      'email.password': 'Password',
      'email.from': 'From address',
      'email.to': 'To address',
    },
  },
};

const LABELS = [
  'Mail server',
  'Port',
  'Encryption',
  'Login',
  'Password',
  'From address',
  'To address',
];

const ANSWER = {
  id: '01J8A0000000000000000000C1',
  kind: 'email',
  name: 'Operations',
  enabled: true,
  email: {
    host: 'mail.example.org',
    port: 587,
    security: 'starttls',
    username: 'keel',
    hasPassword: true,
    from: 'keel@example.org',
    to: 'ops@example.org',
  },
};

const meta: Meta = {
  title: 'Forms/Object parameter',
  decorators: [
    moduleMetadata({ imports: [KeelFormComponent] }),
    withKeel({ boot: KEEL_BOOT.one, messages: MESSAGES }),
  ],
  parameters: { layout: 'padded' },
};

export default meta;
type Story = StoryObj;

function channelStory(values: Record<string, unknown>, host: string): Story {
  return {
    render: () => ({
      props: {
        form: buildForm(descriptorOf(keelDump('admin'), 'notify.channel.set'), {
          values,
          client: new KeelMockClient(),
        }),
      },
      template: '<keel-form [form]="form" />',
    }),
    play: async ({ canvasElement }) => {
      const parts = (): HTMLElement[] => [
        ...canvasElement.querySelectorAll<HTMLElement>('keel-field[data-field^="email."]'),
      ];
      await waitFor(() => expect(parts()).toHaveLength(LABELS.length));
      await expect(
        parts().map((part) => part.querySelector('.label__text')?.textContent?.trim()),
      ).toEqual(LABELS);
      await expect(
        canvasElement
          .querySelector('keel-field[data-field="email"] > [role="group"]')
          ?.getAttribute('aria-label'),
      ).toBe('Email settings');
      const inputOf = (name: string): HTMLInputElement | null =>
        canvasElement.querySelector<HTMLInputElement>(`[data-field="email.${name}"] input`);
      await expect(inputOf('host')?.value).toBe(host);
      await expect(inputOf('password')?.value).toBe('');
      await expect(
        [...canvasElement.querySelectorAll('input')].map((input) => input.value),
      ).not.toContain('[object Object]');
    },
  };
}

export const NewEmailChannel: Story = channelStory({ kind: 'email' }, '');

export const EditedEmailChannel: Story = channelStory(ANSWER, ANSWER.email.host);
