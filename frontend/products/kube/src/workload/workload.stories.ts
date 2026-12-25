import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { WORKLOAD_GET, type WorkloadPage } from './workload';
import { KubeWorkloadComponent, type WorkloadTab } from './workload.component';
import { HEALTHY, MANAGED, PARTIAL, SILENT, TROUBLED } from './workload.fixtures';

const meta: Meta<KubeWorkloadComponent> = {
  title: 'Kube/Workload',
  component: KubeWorkloadComponent,
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: HEALTHY.id } } }],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeWorkloadComponent>;

function shown(page: WorkloadPage, tab: WorkloadTab = 'overview'): Story {
  return {
    decorators: [withKeel({ messages: en, calls: { [WORKLOAD_GET]: okEnvelope(page) } })],
    play: ({ canvasElement }) => {
      if (tab !== 'overview') {
        const tabs = canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]');
        tabs[['overview', 'pods', 'logs', 'versions'].indexOf(tab)]?.click();
      }
    },
  };
}

export const Healthy: Story = shown(HEALTHY);

export const Troubled: Story = shown(TROUBLED);

export const Managed: Story = shown(MANAGED);

export const SilentCluster: Story = shown(SILENT);

export const PartialAnswer: Story = shown(PARTIAL);

export const Log: Story = shown(TROUBLED, 'logs');
