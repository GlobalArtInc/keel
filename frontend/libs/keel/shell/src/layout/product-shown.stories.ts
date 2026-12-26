import { withKeel } from '@globalart/keel/testing';
import type { Meta, StoryObj } from '@storybook/angular';
import { expect, fn, userEvent } from 'storybook/test';
import { KeelProductShownComponent } from './product-shown.component';

const meta: Meta<KeelProductShownComponent> = {
  title: 'Shell/ProductShown',
  component: KeelProductShownComponent,
  decorators: [
    withKeel({
      messages: {
        keel: {
          shell: {
            menu: {
              narrow_only: 'Shown only: {names}',
              narrow_only_more: 'Shown only: {names} and {count} more',
              narrow_show_all: 'Show all',
            },
          },
        },
      },
    }),
  ],
  args: { value: 'billing-prod,data,shop-prod,shop-stage', showAll: fn() },
};

export default meta;
type Story = StoryObj<KeelProductShownComponent>;

export const Narrowed: Story = {
  play: async ({ args, canvasElement }) => {
    await expect(canvasElement.querySelector('[role="status"]')).toHaveTextContent(
      'Shown only: billing-prod, data, shop-prod and 1 more',
    );
    await userEvent.tab();
    await expect(canvasElement.querySelector('button')).toHaveFocus();
    await userEvent.keyboard('{Enter}');
    await expect(args.showAll).toHaveBeenCalled();
  },
};

export const Everything: Story = { args: { value: '*' } };
