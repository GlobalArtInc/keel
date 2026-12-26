import { KeelClient } from '@globalart/keel/client';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { CLUSTER_RECHECK } from '../cluster/cluster';
import { CLUSTER_RIGHTS } from './rights';
import { KubeRightsComponent } from './rights.component';
import { FILE_ACCOUNT, OWN, WITHOUT_OWN_KINDS } from './rights.fixtures';

const meta: Meta<KubeRightsComponent> = {
  title: 'Kube/Cluster rights',
  component: KubeRightsComponent,
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: 'kc_1' } } }],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeRightsComponent>;

function story(answer: Envelope): Story {
  const given = { messages: en, calls: { [CLUSTER_RIGHTS]: answer } };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of([{ name: CLUSTER_RECHECK } as Descriptor]);
    return mock;
  };
  return {
    decorators: [
      applicationConfig({ providers: [{ provide: KeelClient, useFactory: client }] }),
      withKeel(given),
    ],
  };
}

export const OwnAccount: Story = story(okEnvelope(OWN));

export const OwnKindsUnknown: Story = story(okEnvelope(WITHOUT_OWN_KINDS));

export const KubeconfigAccount: Story = story(okEnvelope(FILE_ACCOUNT));

export const Failed: Story = story(
  errorEnvelope({ code: 'unavailable', key: 'kube.cluster.error.timeout', params: {} }),
);
