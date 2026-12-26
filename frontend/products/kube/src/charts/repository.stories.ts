import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { CLUSTER_GET } from '../cluster-edit/edit';
import { CHART_FLUX, REPOSITORY_CREATE, REPOSITORY_GET, type FluxRepositories } from './repository';
import { KubeChartRepositoryComponent } from './repository.component';
import { FLUX_CLUSTER, FLUX_REPOSITORIES, STORED_REPOSITORY } from './repository.fixtures';

const meta: Meta<KubeChartRepositoryComponent> = {
  title: 'Kube/Chart repository',
  component: KubeChartRepositoryComponent,
};

export default meta;
type Story = StoryObj<KubeChartRepositoryComponent>;

async function found(root: HTMLElement, selector: string): Promise<HTMLElement> {
  for (let round = 0; round < 100; round++) {
    const element = root.querySelector<HTMLElement>(selector);
    if (element !== null && !element.matches(':disabled')) {
      return element;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${selector} did not appear`);
}

async function write(root: HTMLElement, field: string, value: string): Promise<void> {
  const input = (await found(root, `[data-field="${field}"] input`)) as HTMLInputElement;
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

function story(
  params: Record<string, string>,
  flux: FluxRepositories = FLUX_REPOSITORIES,
  calls: Record<string, Envelope> = {},
  play?: (root: HTMLElement) => Promise<void>,
): Story {
  const given = {
    messages: en,
    calls: {
      [CHART_FLUX]: okEnvelope(flux),
      [CLUSTER_GET]: okEnvelope({ name: 'production' }),
      [REPOSITORY_GET]: okEnvelope(STORED_REPOSITORY),
      ...calls,
    },
  };
  const shown: Story = {
    decorators: [
      applicationConfig({ providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params } }] }),
      withKeel(given),
    ],
  };
  if (play) {
    shown.play = ({ canvasElement }) => play(canvasElement);
  }
  return shown;
}

export const Index: Story = story({ cluster: FLUX_CLUSTER });

export const Oci: Story = story({ cluster: FLUX_CLUSTER }, FLUX_REPOSITORIES, {}, async (root) => {
  (await found(root, '[data-flux="shop"] button.take')).click();
});

export const FluxEmpty: Story = story({ cluster: FLUX_CLUSTER }, { refusal: null, items: [] });

export const FieldErrors: Story = story(
  { cluster: FLUX_CLUSTER },
  FLUX_REPOSITORIES,
  {
    [REPOSITORY_CREATE]: errorEnvelope({
      code: 'validation',
      key: 'kube.cluster.error.exists',
      params: { name: 'shop' },
      fields: [{ path: 'name' }],
    }),
  },
  async (root) => {
    await write(root, 'name', 'shop');
    await write(root, 'url', 'https://charts.example.com/shop');
    (await found(root, 'button.save')).click();
  },
);

export const Edit: Story = story({ id: STORED_REPOSITORY.id });
