import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { mergeMessages, okEnvelope, pageEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import core from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import publish from '../../../../../products/containers/crates/containers-publish/i18n/en.json';
import stacks from '../../../../../products/containers/crates/containers-stacks/i18n/en.json';
import { PUBLICATION_LIST, type PublicationRow } from '../container/container';
import {
  SERVER_OPTIONS,
  STACK_CHECK,
  STACK_GET,
  STACK_PLAN,
  STACK_REMOVE_PREVIEW,
  type Checked,
  type StackDetail,
} from './stack';
import { ContainersStackComponent } from './stack.component';
import {
  API_ADDRESS,
  CLEAN,
  FOREIGN,
  LONG_ADDRESS,
  MOVED,
  OPENED,
  PLAN,
  REFUSED,
  REMOVE_PLAIN,
  REMOVE_PUBLISHED,
  SHOP,
  SHOP_OPENING,
  SHOP_WITH_ENV,
  SHOP_WITH_PORTS,
  WEB_ADDRESS,
} from './stack.fixtures';

const en = mergeMessages(mergeMessages(core, stacks), publish);

const meta: Meta<ContainersStackComponent> = {
  title: 'Containers/Stack',
  component: ContainersStackComponent,
};

export default meta;
type Story = StoryObj<ContainersStackComponent>;

function shown(
  detail: StackDetail,
  checked: Checked,
  rows: PublicationRow[] = [],
  removal = REMOVE_PLAIN,
): Story {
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
          [STACK_REMOVE_PREVIEW]: okEnvelope(removal),
          [PUBLICATION_LIST]: pageEnvelope(rows),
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

export const StackPublished: Story = shown(SHOP_WITH_PORTS, MOVED, [API_ADDRESS, WEB_ADDRESS]);

export const StackOpensPort: Story = shown(SHOP_OPENING, OPENED);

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

export const StackRemovePublished: Story = {
  ...shown(SHOP_WITH_PORTS, CLEAN, [API_ADDRESS, WEB_ADDRESS], REMOVE_PUBLISHED),
  play: async ({ canvasElement }) => {
    (await found(canvasElement, '.buttons .remove')).click();
    await found(canvasElement.ownerDocument.body, '[role="alertdialog"]');
  },
};

export const StackLongDomain: Story = {
  ...shown(SHOP_WITH_PORTS, MOVED, [API_ADDRESS, LONG_ADDRESS]),
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
};
