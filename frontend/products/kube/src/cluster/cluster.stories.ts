import { KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import {
  errorEnvelope,
  keelStoryClient,
  mergeMessages,
  okEnvelope,
  withKeel,
  type WithKeelOptions,
} from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import screen from '../../../../../products/kube/i18n/en.json';
import { CLUSTER_LOAD, CLUSTER_OVERVIEW, type ClusterLoad, type ClusterPage } from './cluster';
import { KubeClusterComponent } from './cluster.component';
import {
  DENIED,
  EMPTY_LOAD,
  FULL,
  FUNCTIONS,
  HEALTHY,
  LEFTOVER,
  LEFT_OUT_NAMESPACES,
  LOAD,
  NARROWED,
  NO_METRICS,
  PROBLEM_TEXTS,
  REFUSED_FILE,
  SILENT,
  TERMINAL_WAITING,
  UNCHECKED,
  UNCOUNTED_NAMESPACES,
  UNREAD,
  WAITING,
} from './cluster.fixtures';

const meta: Meta<KubeClusterComponent> = {
  title: 'Kube/Cluster',
  component: KubeClusterComponent,
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: FULL.id } } }],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeClusterComponent>;

function story(options: WithKeelOptions, waiting = false): Story {
  const messages = mergeMessages(mergeMessages(en, screen), PROBLEM_TEXTS);
  const given = { ...options, messages };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(FUNCTIONS);
    if (waiting) {
      mock.call = () => NEVER;
    }
    return mock;
  };
  return {
    decorators: [
      applicationConfig({ providers: [{ provide: KeelClient, useFactory: client }] }),
      withKeel(given),
    ],
  };
}

function shown(page: ClusterPage, load: ClusterLoad = LOAD): Story {
  return story({
    calls: { [CLUSTER_OVERVIEW]: okEnvelope(page), [CLUSTER_LOAD]: okEnvelope(load) },
  });
}

export const Full: Story = shown(FULL);

export const NoProblems: Story = shown(HEALTHY);

export const ThreeNamespaces: Story = shown(NARROWED);

export const NamespacesLeftOut: Story = shown(LEFT_OUT_NAMESPACES);

export const NamespacesUncounted: Story = shown(UNCOUNTED_NAMESPACES);

export const Loading: Story = story({}, true);

export const Failed: Story = story({
  calls: {
    [CLUSTER_OVERVIEW]: errorEnvelope({
      code: 'unavailable',
      key: 'kube.cluster.error.timeout',
      params: {},
    }),
    [CLUSTER_LOAD]: okEnvelope(LOAD),
  },
});

export const SilentCluster: Story = shown(SILENT);

export const Denied: Story = shown(DENIED);

export const Unread: Story = shown(UNREAD);

export const NoMetrics: Story = shown(NO_METRICS);

export const NoMeasurements: Story = shown(FULL, EMPTY_LOAD);

export const RightsWaiting: Story = shown(WAITING);

export const RightsLeftOver: Story = shown(LEFTOVER);

export const KubeconfigWithoutRight: Story = shown(REFUSED_FILE);

export const RightsUnchecked: Story = shown(UNCHECKED);

export const TerminalNotGranted: Story = shown(TERMINAL_WAITING);
