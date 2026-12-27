import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { componentWrapperDecorator, type Meta, type StoryObj } from '@storybook/angular';
import { expect, screen, userEvent, waitFor } from 'storybook/test';
import en from '../../../../../../crates/kernel/i18n/en.json';
import type { NarrowView } from './product-narrow';
import { KeelProductNarrowComponent } from './product-narrow.component';

const NAMES = Array.from({ length: 300 }, (_, index) => `team-${String(index).padStart(3, '0')}`);

const VIEW: NarrowView = {
  label: 'Namespaces',
  func: 'kube.namespace.options',
  scopeParam: 'cluster',
  scopeValue: 'c1',
  value: 'team-120,team-240',
  dimmed: false,
};

const CALLS = {
  'kube.namespace.options': okEnvelope({
    data: NAMES.map((name) => ({ value: name, label: name, hint: '3 pods' })),
    more: false,
    total: NAMES.length,
  }),
};

const meta: Meta<KeelProductNarrowComponent> = {
  title: 'Shell/ProductNarrow',
  component: KeelProductNarrowComponent,
  decorators: [
    componentWrapperDecorator((story) => `<div style="width: 264px">${story}</div>`),
    withKeel({ calls: CALLS, messages: en }),
  ],
  args: { view: VIEW },
};

export default meta;
type Story = StoryObj<KeelProductNarrowComponent>;

export const ThreeHundred: Story = {
  play: async ({ canvasElement }) => {
    const trigger = canvasElement.querySelector<HTMLButtonElement>('button.narrow');
    await expect(trigger).toHaveTextContent('team-120 +1');
    await userEvent.click(trigger!);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(302));
    const options = screen.getAllByRole('option');
    await expect(options[2]).toHaveAttribute('data-value', 'team-120');
    await expect(options[3]).toHaveAttribute('data-value', 'team-240');
    await expect(options[4]).toHaveAttribute('data-value', 'team-000');
    await waitFor(() => expect(screen.getByRole('textbox')).toHaveFocus());
    await userEvent.keyboard('{ArrowDown}{End}');
    await expect(screen.getAllByRole('option').at(-1)).toHaveFocus();
    await userEvent.keyboard('{Escape}');
    await expect(screen.queryByRole('option')).toBeNull();
  },
};

export const Dimmed: Story = {
  args: { view: { ...VIEW, value: '*', dimmed: true } },
};
