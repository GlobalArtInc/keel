import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { KeelScreenComponent } from '@globalart/keel/renderer';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import {
  CONTAINER_TOTALS,
  CONTAINERS,
  IMAGE_TOTALS,
  IMAGES,
  NETWORKS,
  NOT_CONFIGURED_NOTE,
  REGISTRIES,
  SERVER_OPTIONS,
  SERVER_TOTALS,
  SERVERS,
  SILENT_NOTE,
  STACKS,
  VOLUMES,
} from './lists.fixtures';

interface ListArgs {
  func: string;
}

const meta: Meta<ListArgs> = {
  title: 'Containers/Lists',
  decorators: [moduleMetadata({ imports: [KeelScreenComponent] })],
  parameters: { layout: 'padded' },
  argTypes: { func: { control: false } },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" />',
  }),
};

export default meta;
type Story = StoryObj<ListArgs>;

function listed(
  func: string,
  rows: readonly object[],
  totals: Record<string, unknown> | null = null,
  notes: string[] = [],
): Story {
  return {
    args: { func },
    decorators: [
      withKeel({
        calls: {
          [func]: okEnvelope({ data: [...rows], total: rows.length, totals, notes }),
          'containers.server.options': okEnvelope(SERVER_OPTIONS),
        },
      }),
    ],
  };
}

export const Containers: Story = listed('containers.container.list', CONTAINERS, CONTAINER_TOTALS, [
  SILENT_NOTE,
]);

export const Stacks: Story = listed('containers.stack.list', STACKS);

export const Images: Story = listed('containers.image.list', IMAGES, IMAGE_TOTALS, [SILENT_NOTE]);

export const Volumes: Story = listed('containers.volume.list', VOLUMES, null, [SILENT_NOTE]);

export const Networks: Story = listed('containers.network.list', NETWORKS, null, [SILENT_NOTE]);

export const Registries: Story = listed('containers.registry.list', REGISTRIES);

export const Servers: Story = listed('containers.server.list', SERVERS, SERVER_TOTALS, [
  SILENT_NOTE,
]);

export const NotConfigured: Story = {
  ...listed('containers.container.list', [], null, [NOT_CONFIGURED_NOTE]),
  parameters: { a11y: { config: { rules: [{ id: 'heading-order', enabled: false }] } } },
};
