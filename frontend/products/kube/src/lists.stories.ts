import type { Page } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelScreenComponent } from '@globalart/keel/renderer';
import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import {
  CERTIFICATE_COLUMNS,
  CERTIFICATES,
  CLUSTER,
  CLUSTER_OPTIONS,
  CONFIG_MAPS,
  DEFINITIONS,
  DEPLOYMENTS,
  EVENTS,
  GATEWAYS,
  HTTP_ROUTES,
  KUSTOMIZATIONS,
  NAMESPACE_OPTIONS,
  NAMESPACES,
  NODES,
  PODS,
  ROLE_BINDINGS,
  SECRETS,
  SERVICES,
  STORAGE_CLASSES,
  VOLUME_CLAIMS,
} from './lists.fixtures';

interface ListArgs {
  func: string;
  params: Record<string, string>;
}

interface ListedOptions {
  params?: Record<string, string>;
  page?: Partial<Pick<Page<unknown>, 'heading' | 'columns' | 'notice' | 'footer'>>;
}

const meta: Meta<ListArgs> = {
  title: 'Kube/Lists',
  decorators: [
    moduleMetadata({ imports: [KeelScreenComponent] }),
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: CLUSTER } } }],
    }),
  ],
  parameters: { layout: 'padded' },
  argTypes: { func: { control: false } },
  render: (args) => ({
    props: args,
    template: '<keel-screen [func]="func" [params]="params" />',
  }),
};

export default meta;
type Story = StoryObj<ListArgs>;

function listed(func: string, rows: readonly object[], options: ListedOptions = {}): Story {
  return {
    args: { func, params: { cluster: CLUSTER, ...options.params } },
    decorators: [
      withKeel({
        calls: {
          [func]: okEnvelope({ data: [...rows], total: rows.length, ...options.page }),
          'kube.cluster.options': okEnvelope(CLUSTER_OPTIONS),
          'kube.namespace.options': okEnvelope(NAMESPACE_OPTIONS),
          'kube.workload.namespaces': okEnvelope(NAMESPACE_OPTIONS),
        },
      }),
    ],
  };
}

export const Nodes: Story = listed('kube.node.list', NODES);

export const Namespaces: Story = listed('kube.namespace.list', NAMESPACES);

export const Events: Story = listed('kube.event.list', EVENTS);

export const Pods: Story = listed('kube.pod.list', PODS);

export const Deployments: Story = listed('kube.deployment.list', DEPLOYMENTS);

export const DeploymentsUnread: Story = listed('kube.deployment.list', [], {
  page: {
    notice: {
      tone: 'warning',
      title: 'The cluster could not be read',
      text: 'The cluster did not answer in time. Try again in a moment',
      open: {
        label: 'Open the cluster',
        screen: 'kube.cluster.overview',
        params: { cluster: CLUSTER },
      },
    },
  },
});

export const DeploymentsStale: Story = listed('kube.deployment.list', DEPLOYMENTS, {
  page: { footer: 'The cluster did not answer in time. The list shows what was read before' },
});

export const ConfigMaps: Story = listed('kube.config_map.list', CONFIG_MAPS);

export const Secrets: Story = listed('kube.secret.list', SECRETS);

export const Services: Story = listed('kube.service.list', SERVICES);

export const Gateways: Story = listed('kube.gateway.list', GATEWAYS);

export const HttpRoutes: Story = listed('kube.http_route.list', HTTP_ROUTES);

export const VolumeClaims: Story = listed('kube.volume_claim.list', VOLUME_CLAIMS);

export const StorageClasses: Story = listed('kube.storage_class.list', STORAGE_CLASSES);

export const Kustomizations: Story = listed('kube.kustomization.list', KUSTOMIZATIONS);

export const RoleBindings: Story = listed('kube.role_binding.list', ROLE_BINDINGS);

export const Definitions: Story = listed('kube.definition.list', DEFINITIONS);

export const CustomObjects: Story = listed('kube.custom.list', CERTIFICATES, {
  params: { kind: 'certificates.cert-manager.io' },
  page: { heading: 'Certificate (cert-manager.io)', columns: CERTIFICATE_COLUMNS },
});
