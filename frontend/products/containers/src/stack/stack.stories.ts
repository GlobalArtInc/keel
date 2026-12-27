import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { mergeMessages, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import core from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import stacks from '../../../../../products/containers/crates/containers-stacks/i18n/en.json';
import {
  SERVER_OPTIONS,
  STACK_CHECK,
  STACK_GET,
  STACK_PLAN,
  type Checked,
  type StackDetail,
} from './stack';
import { ContainersStackComponent } from './stack.component';
import { CLEAN, FOREIGN, PLAN, REFUSED, SHOP, SHOP_WITH_ENV } from './stack.fixtures';

const en = mergeMessages(core, stacks);

const meta: Meta<ContainersStackComponent> = {
  title: 'Containers/Stack',
  component: ContainersStackComponent,
};

export default meta;
type Story = StoryObj<ContainersStackComponent>;

function shown(detail: StackDetail, checked: Checked): Story {
  const plan = { ...PLAN, plan: checked.applicable ? PLAN.plan : null, checked };
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: detail.id } } }],
      }),
      withKeel({
        messages: en,
        calls: {
          [STACK_GET]: okEnvelope(detail),
          [STACK_PLAN]: okEnvelope(plan),
          [STACK_CHECK]: okEnvelope(checked),
        },
      }),
    ],
  };
}

export const NewEmpty: Story = {
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: {} } }],
    }),
    withKeel({
      messages: en,
      calls: {
        [SERVER_OPTIONS]: okEnvelope({ data: [{ value: 'S1', label: 'app-1' }], more: false }),
      },
    }),
  ],
};

export const Refused: Story = shown(SHOP_WITH_ENV, REFUSED);

export const ReadyToApply: Story = shown(SHOP, CLEAN);

export const Applying: Story = shown(
  { ...SHOP, operation: { task: 't1', function: 'containers.stack.apply' } },
  CLEAN,
);

export const FailedHalfway: Story = shown(
  {
    ...SHOP,
    state: 'partial',
    error: 'shop-web did not start. Already changed: shop-api. The rest keep running',
  },
  CLEAN,
);

export const RunningUnchanged: Story = shown(
  { ...SHOP, appliedFile: SHOP.file },
  { ...CLEAN, changes: CLEAN.changes?.filter((change) => change.action === 'keep') ?? null },
);

export const TakenByAnotherStack: Story = shown(SHOP, FOREIGN);
