import type { Choices } from '@globalart/keel/meta';
import { KeelScreenComponent } from '@globalart/keel/renderer';
import { okEnvelope, withKeel, type CannedAnswer } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import publish from '../../../../../products/containers/crates/containers-publish/i18n/en.json';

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
