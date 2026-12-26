import { withKeel } from '@globalart/keel/testing';
import type { Meta, StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { PICKER_KEYS } from './namespaces';
import { KubeNamespacesComponent } from './namespaces.component';
import { namespaceChoices } from './namespaces.fixtures';

const meta: Meta<KubeNamespacesComponent> = {
  title: 'Kube/Namespace picker',
  component: KubeNamespacesComponent,
  decorators: [withKeel({ messages: en })],
  args: { label: 'Namespaces' },
};

export default meta;
type Story = StoryObj<KubeNamespacesComponent>;

export const Five: Story = { args: { choices: namespaceChoices(5) } };

export const Fifty: Story = { args: { choices: namespaceChoices(50), picking: 'left' } };

export const FiveHundred: Story = { args: { choices: namespaceChoices(500) } };

export const OutsideRights: Story = {
  args: {
    choices: namespaceChoices(5),
    addable: false,
    absentKey: PICKER_KEYS.outside,
  },
};

export const NoRightToList: Story = {
  args: {
    choices: null,
    reason: 'The namespaces could not be listed. The token may not list namespaces',
  },
};
