import { okEnvelope, errorEnvelope, withKeel } from '@globalart/keel/testing';
import type { Envelope } from '@globalart/keel/meta';
import type { Meta, StoryObj } from '@storybook/angular';
import en from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import {
  CONTAINER_CREATE,
  NETWORK_OPTIONS,
  SERVER_DEFAULTS,
  SERVER_OPTIONS,
  VOLUME_LIST,
} from './create';
import { ContainersCreateComponent } from './create.component';
import {
  FORBIDDEN,
  NETWORK_CHOICES,
  ONE_SERVER,
  SERVER_CHOICES,
  SEVERAL_SERVERS,
  VOLUME_PAGE,
} from './create.fixtures';

const meta: Meta<ContainersCreateComponent> = {
  title: 'Containers/New container',
  component: ContainersCreateComponent,
};

export default meta;
type Story = StoryObj<ContainersCreateComponent>;

function answered(calls: Record<string, Envelope> = {}) {
  return [
    withKeel({
      messages: en,
      calls: {
        [VOLUME_LIST]: okEnvelope(VOLUME_PAGE),
        [NETWORK_OPTIONS]: okEnvelope(NETWORK_CHOICES),
        [SERVER_DEFAULTS]: okEnvelope(ONE_SERVER),
        ...calls,
      },
    }),
  ];
}

function drawn(): Promise<void> {
  return new Promise((done) => setTimeout(done, 50));
}

async function press(root: ParentNode, selector: string): Promise<void> {
  root.querySelector<HTMLElement>(selector)?.click();
  await drawn();
}

function type(root: ParentNode, selector: string, value: string): void {
  const input = root.querySelector<HTMLInputElement>(selector);
  if (input !== null) {
    input.value = value;
    input.dispatchEvent(new Event('input', { bubbles: true }));
  }
}

function pasteInto(root: ParentNode, selector: string, text: string): void {
  const data = new DataTransfer();
  data.setData('text/plain', text);
  root
    .querySelector(selector)
    ?.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, clipboardData: data }));
}

async function fill(root: HTMLElement): Promise<void> {
  await drawn();
  type(root, '[data-field="image"] input', 'ghost:6');
  type(root, '[data-field="name"] input', 'magazine');
  type(root, '[data-field="port"] input', '2368');
  await press(root, '.add-variable');
  pasteInto(
    root,
    '[data-field="variables"] .key input',
    'url=https://magazine.example.com\nNODE_ENV=production',
  );
  await press(root, '.add-secret');
  type(root, '[data-field="secrets"] .key input', 'mail__auth__pass');
  type(root, '[data-field="secrets"] .held input', 'not-a-secret');
  await press(root, '.add-volume');
  type(root, '[data-field="volumes"] .key input', 'magazine-content');
  type(root, '[data-field="volumes"] .held input', '/var/lib/ghost/content');
  type(root, '[data-field="memory"] input', '512');
  type(root, '[data-field="cpu"] input', '1');
  await drawn();
}

async function attach(
  root: HTMLElement,
  at: number,
  path: string,
  content: string,
  secret: boolean,
): Promise<void> {
  await press(root, '.add-file');
  const row = root.querySelectorAll<HTMLElement>('[data-field="files"] [data-row]')[at];
  type(row, '.held input', path);
  row.querySelector('.held input')?.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
  type(row, '.content textarea', content);
  if (secret) {
    await press(row, 'phx-checkbox input');
  }
}

export const Empty: Story = { decorators: answered() };

export const Filled: Story = {
  decorators: answered(),
  play: ({ canvasElement }) => fill(canvasElement),
};

export const SeveralServers: Story = {
  decorators: answered({
    [SERVER_DEFAULTS]: okEnvelope(SEVERAL_SERVERS),
    [SERVER_OPTIONS]: okEnvelope(SERVER_CHOICES),
  }),
  play: ({ canvasElement }) => fill(canvasElement),
};

export const TwoFiles: Story = {
  decorators: answered(),
  play: async ({ canvasElement }) => {
    await fill(canvasElement);
    await attach(
      canvasElement,
      0,
      '/var/lib/ghost/config.production.json',
      '{\n  "url": "https://magazine.example.com"\n}\n',
      false,
    );
    await attach(canvasElement, 1, '/var/lib/ghost/keys/signing.key', 'not-a-key\n', true);
  },
};

export const RefusedByServer: Story = {
  decorators: answered({
    [CONTAINER_CREATE]: errorEnvelope({
      code: 'validation',
      key: 'containers.container.error.variable',
      fields: [
        { path: 'name', key: 'containers.container.error.taken', params: { name: 'magazine' } },
        { path: 'variables[1].name' },
        { path: 'volumes[0].target', key: 'containers.container.error.target' },
      ],
    }),
  }),
  play: async ({ canvasElement }) => {
    await fill(canvasElement);
    await press(canvasElement, '.create');
  },
};

export const ListsUnavailable: Story = {
  decorators: answered({
    [VOLUME_LIST]: errorEnvelope(FORBIDDEN),
    [NETWORK_OPTIONS]: errorEnvelope(FORBIDDEN),
  }),
  play: async ({ canvasElement }) => {
    await drawn();
    await press(canvasElement, '.add-volume');
  },
};
