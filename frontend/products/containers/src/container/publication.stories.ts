import type { Choices } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelScreenComponent } from '@globalart/keel/renderer';
import {
  mergeMessages,
  okEnvelope,
  pageEnvelope,
  withKeel,
  type CannedAnswer,
} from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import core from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import publish from '../../../../../products/containers/crates/containers-publish/i18n/en.json';
import {
  CONTAINER_GET,
  PORT_LIST,
  PUBLICATION_LIST,
  type ContainerPage,
  type PortRow,
  type PublicationRow,
} from './container';
import { ContainersContainerComponent } from './container.component';
import {
  EXPOSED,
  EXPOSED_PORT_ROW,
  EXPOSED_ROW,
  LOCAL_PORT_ROW,
  NO_PORTS,
  OWNED,
  PUBLISHED_PORT_ROW,
  PUBLISHED_ROW,
  UNPUBLISHED_ROW,
} from './container.fixtures';

interface PublicationArgs {
  func: string;
  params: Record<string, unknown> | null;
}

const CONTAINER_ID = '01J8A0000000000000000000P1';
const USER_ID = '01J8A0000000000000000000S1';
const PUBLICATION_ID = '01J8A0000000000000000000Q1';

const UNNAMED_CONTROLS = {
  config: {
    rules: [
      { id: 'label', enabled: false },
      { id: 'label-title-only', enabled: false },
      { id: 'button-name', enabled: false },
    ],
  },
};

const CONTAINERS: Choices = {
  data: [{ value: CONTAINER_ID, label: 'shop-api' }],
  more: false,
};

const PORTS: Choices = {
  data: [
    { value: '3000/tcp', label: '3000/tcp' },
    { value: '9090/tcp', label: '9090/tcp' },
  ],
  more: false,
};

const USERS: Choices = {
  data: [{ value: USER_ID, label: 'shop' }],
  more: false,
};

const NO_USERS: Choices = { data: [], more: false };

const PUBLICATION = {
  id: PUBLICATION_ID,
  port: '3000/tcp',
  domain: 'admin.example.com',
};

const PUBLISH: Record<string, CannedAnswer> = {
  'containers.publication.defaults': okEnvelope({
    noUser: null,
    user: USER_ID,
    letsEncrypt: true,
  }),
  'containers.publication.containers': okEnvelope(CONTAINERS),
  'containers.publication.ports': okEnvelope(PORTS),
  'containers.publication.users': okEnvelope(USERS),
};

const NO_HOSTING_USER: Record<string, CannedAnswer> = {
  ...PUBLISH,
  'containers.publication.defaults': okEnvelope({
    noUser: publish.containers.publication.hint.no_user,
    user: null,
    letsEncrypt: true,
  }),
  'containers.publication.users': okEnvelope(NO_USERS),
};

const CHANGE: Record<string, CannedAnswer> = {
  'containers.publication.get': okEnvelope(PUBLICATION),
  'containers.publication.ports': okEnvelope(PORTS),
};

const meta: Meta<PublicationArgs> = {
  title: 'Containers/Publication',
  decorators: [moduleMetadata({ imports: [KeelScreenComponent] })],
  parameters: { layout: 'padded', a11y: UNNAMED_CONTROLS },
  argTypes: {
    func: { control: false },
    params: { control: 'object' },
  },
  args: { func: 'containers.publication.create', params: null },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" [params]="params" />',
  }),
};

export default meta;
type Story = StoryObj<PublicationArgs>;

export const Publish: Story = {
  args: {
    func: 'containers.publication.create',
    params: { container: CONTAINER_ID, port: '3000/tcp' },
  },
  decorators: [withKeel({ messages: publish, calls: PUBLISH })],
};

export const NoHostingUser: Story = {
  args: {
    func: 'containers.publication.create',
    params: { container: CONTAINER_ID, port: '3000/tcp' },
  },
  decorators: [withKeel({ messages: publish, calls: NO_HOSTING_USER })],
};

export const Change: Story = {
  args: {
    func: 'containers.publication.edit',
    params: { id: PUBLICATION_ID },
  },
  decorators: [withKeel({ messages: publish, calls: CHANGE })],
};

const ADDRESSES: Choices = {
  data: [
    { value: '203.0.113.10', label: '203.0.113.10:9090' },
    { value: '10.20.0.21', label: '10.20.0.21:9090' },
  ],
  more: false,
};

const OPENING: Record<string, CannedAnswer> = {
  'containers.container.port.get': okEnvelope({
    id: LOCAL_PORT_ROW.id,
    port: 9090,
    serverPort: 9090,
    address: null,
  }),
  'containers.container.port.addresses': okEnvelope(ADDRESSES),
};

const PHONE: Story = {
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
};

function page(shown: ContainerPage, publications: PublicationRow[], ports: PortRow[]): Story {
  return {
    render: () => ({ template: '<keel-containers-container />' }),
    decorators: [
      moduleMetadata({ imports: [ContainersContainerComponent] }),
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: shown.id } } }],
      }),
      withKeel({
        messages: mergeMessages(core, publish),
        calls: {
          [CONTAINER_GET]: okEnvelope(shown),
          [PUBLICATION_LIST]: pageEnvelope(publications),
          [PORT_LIST]: pageEnvelope(ports),
        },
      }),
    ],
  };
}

async function found(root: HTMLElement, selector: string): Promise<HTMLElement> {
  for (let round = 0; round < 100; round++) {
    const element = root.querySelector<HTMLElement>(selector);
    if (element !== null) {
      return element;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${selector} did not appear`);
}

export const PortMenu: Story = {
  ...page(OWNED, [PUBLISHED_ROW, UNPUBLISHED_ROW], [PUBLISHED_PORT_ROW, LOCAL_PORT_ROW]),
  play: async ({ canvasElement }) => {
    (await found(canvasElement, '.address tr[data-port="9090/tcp"] button.more')).click();
    await found(canvasElement.ownerDocument.body, '.cdk-overlay-container [data-action="open"]');
  },
};

export const PortOpen: Story = page(
  EXPOSED,
  [PUBLISHED_ROW, EXPOSED_ROW],
  [PUBLISHED_PORT_ROW, EXPOSED_PORT_ROW],
);

export const NoPorts: Story = page(NO_PORTS, [], []);

export const PortsNarrow: Story = {
  ...page(OWNED, [PUBLISHED_ROW, UNPUBLISHED_ROW], [PUBLISHED_PORT_ROW, LOCAL_PORT_ROW]),
  ...PHONE,
};

export const OpenToInternet: Story = {
  args: {
    func: 'containers.container.port.open',
    params: { id: LOCAL_PORT_ROW.id },
  },
  decorators: [withKeel({ messages: core, calls: OPENING })],
};
