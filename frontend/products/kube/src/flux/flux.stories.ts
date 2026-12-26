import { KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { FLUX_OVERVIEW, type FluxPage } from './flux';
import { KubeFluxComponent } from './flux.component';
import { ABSENT, FULL, FUNCTIONS, HEALTHY, HUGE, NARROWED, PARTIAL } from './flux.fixtures';

const meta: Meta<KubeFluxComponent> = {
  title: 'Kube/Flux',
  component: KubeFluxComponent,
  decorators: [
    applicationConfig({
      providers: [
        { provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: FULL.cluster.id } } },
      ],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeFluxComponent>;

function shown(page: FluxPage): Story {
  const given = { messages: en, calls: { [FLUX_OVERVIEW]: okEnvelope(page) } };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(FUNCTIONS);
    return mock;
  };
  return {
    decorators: [
      applicationConfig({ providers: [{ provide: KeelClient, useFactory: client }] }),
      withKeel(given),
    ],
  };
}

export const Full: Story = shown(FULL);

export const AllGood: Story = shown(HEALTHY);

export const ThreeNamespaces: Story = shown(NARROWED);

export const PartlyUnread: Story = shown(PARTIAL);

export const Absent: Story = shown(ABSENT);

export const BigNumbersAndLongNames: Story = shown(HUGE);
