import type { Notice } from '@globalart/keel/meta';
import { KeelScreenComponent } from '@globalart/keel/renderer';
import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { provideKeelPanel } from './panel';
import {
  ADDRESS_TASK,
  COMMAND_TASK,
  UPCOMING,
  RESTORED_TASKS,
  TASKS,
  ZONES,
  type ScheduleTask,
} from './schedule.fixtures';

interface ScreenArgs {
  func: string;
  params: Record<string, string>;
}

const LIST = 'hosting.schedule.list';

const meta: Meta<ScreenArgs> = {
  title: 'Panel/Schedule',
  decorators: [
    moduleMetadata({ imports: [KeelScreenComponent] }),
    applicationConfig({ providers: [provideKeelPanel()] }),
  ],
  parameters: { layout: 'padded' },
  argTypes: { func: { control: false } },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" [params]="params" />',
  }),
};

export default meta;
type Story = StoryObj<ScreenArgs>;

function listed(rows: readonly ScheduleTask[], notice: Notice | null = null): Story {
  return {
    args: { func: LIST, params: {} },
    decorators: [
      withKeel({
        level: 'user',
        calls: {
          [LIST]: okEnvelope({
            data: [...rows],
            total: rows.length,
            totals: { kept: rows.length, limit: 20 },
            footer: rows.length > 0 ? `${rows.length} of 20` : null,
            notice,
          }),
        },
      }),
    ],
  };
}

function edited(task: ScheduleTask): Story {
  return {
    args: { func: 'hosting.schedule.edit', params: { id: task.id } },
    decorators: [
      withKeel({
        level: 'user',
        calls: {
          'hosting.schedule.get': okEnvelope(task),
          'hosting.schedule.recompute': okEnvelope({ values: { upcoming: [UPCOMING] } }),
          'hosting.schedule.timezones': okEnvelope(ZONES),
        },
      }),
    ],
  };
}

export const Tasks: Story = listed(TASKS);

export const Empty: Story = {
  ...listed([]),
  parameters: { a11y: { config: { rules: [{ id: 'heading-order', enabled: false }] } } },
};

export const FromABackup: Story = listed(RESTORED_TASKS, {
  tone: 'warning',
  title: 'Tasks from the backup wait to be turned on: 3',
  text: 'Turn them off on the old server and turn them on here.',
  open: { label: 'Turn all on', screen: LIST, action: 'confirmAll', params: {} },
});

export const CommandForm: Story = edited(COMMAND_TASK);

export const AddressForm: Story = edited(ADDRESS_TASK);
