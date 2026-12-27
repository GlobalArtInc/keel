import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { okEnvelope, withKeel, type WithKeelOptions } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { NAMESPACE_OPTIONS } from '../shared/namespaces';
import { CLUSTER_OPTIONS, CREATE, CREATE_CHECK, CREATE_START } from './create';
import { KubeCreateComponent } from './create.component';
import {
  AGENT,
  BROKEN,
  CHECKOUT,
  CLUSTERS,
  CLUSTER_ID,
  EXISTING,
  JOBS,
  JOBS_CHECK,
  NAMESPACES,
  PARTLY_MADE,
  REFUSED_CHECK,
  RISKY_CHECK,
  VIEW_ONLY,
  started,
} from './create.fixtures';

const meta: Meta<KubeCreateComponent> = {
  title: 'Kube/Create from YAML',
  component: KubeCreateComponent,
};

export default meta;
type Story = StoryObj<KubeCreateComponent>;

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

function story(
  calls: NonNullable<WithKeelOptions['calls']>,
  presses: string[] = [],
  params: Record<string, string> = { cluster: CLUSTER_ID },
): Story {
  return {
    decorators: [
      applicationConfig({ providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params } }] }),
      withKeel({
        messages: en,
        calls: {
          [NAMESPACE_OPTIONS]: okEnvelope(NAMESPACES),
          [CLUSTER_OPTIONS]: okEnvelope(CLUSTERS),
          ...calls,
        },
      }),
    ],
    play: async ({ canvasElement }) => {
      for (const selector of presses) {
        (await found(canvasElement, selector)).click();
      }
    },
  };
}

export const ObjectCreateForm: Story = story({ [CREATE_START]: okEnvelope(started()) });

export const ObjectCreateErrors: Story = story(
  {
    [CREATE_START]: okEnvelope(started({ text: BROKEN })),
    [CREATE_CHECK]: okEnvelope(REFUSED_CHECK),
  },
  ['button.check'],
);

export const ObjectCreateWarning: Story = story(
  {
    [CREATE_START]: okEnvelope(started({ text: AGENT })),
    [CREATE_CHECK]: okEnvelope(RISKY_CHECK),
  },
  ['button.check'],
);

export const ObjectCreateResult: Story = story(
  {
    [CREATE_START]: okEnvelope(started({ text: JOBS })),
    [CREATE_CHECK]: okEnvelope(JOBS_CHECK),
    [CREATE]: okEnvelope(PARTLY_MADE),
  },
  ['button.check', 'button.create'],
);

export const ObjectCreateExists: Story = story(
  {
    [CREATE_START]: okEnvelope(started({ text: CHECKOUT })),
    [CREATE_CHECK]: okEnvelope(EXISTING),
  },
  ['button.check'],
);

export const ObjectCreateRefusal: Story = story({ [CREATE_START]: okEnvelope(VIEW_ONLY) });

export const ObjectCreateCluster: Story = story({}, [], {});
