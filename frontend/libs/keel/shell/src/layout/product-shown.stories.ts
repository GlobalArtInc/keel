import { withKeel } from '@globalart/keel/testing';
import type { Meta, StoryObj } from '@storybook/angular';
import { expect, fn, userEvent } from 'storybook/test';
import en from '../../../../../../crates/kernel/i18n/en.json';
import { KeelProductShownComponent } from './product-shown.component';

const meta: Meta<KeelProductShownComponent> = {
  title: 'Shell/ProductShown',
  component: KeelProductShownComponent,
  decorators: [withKeel({ messages: en })],
  args: {
    value: 'billing-prod,data,shop-prod,shop-stage,team-a,team-b,team-c',
    showAll: fn(),
  },
};

export default meta;
type Story = StoryObj<KeelProductShownComponent>;

export const Narrowed: Story = {
  play: async ({ args, canvasElement }) => {
    await expect(canvasElement.querySelector('[role="status"]')).toHaveTextContent(
      'Shown only: billing-prod, data, shop-prod, shop-stage, team-a and 2 more',
    );
    await userEvent.tab();
    await expect(canvasElement.querySelector('button')).toHaveFocus();
    await userEvent.keyboard('{Enter}');
    await expect(args.showAll).toHaveBeenCalled();
  },
};

export const Everything: Story = { args: { value: '*' } };
