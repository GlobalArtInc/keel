import { KeelClient } from '@globalart/keel/client';
import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { BESIDE } from '../shared/beside-story.fixtures';
import { KubeSecretPageComponent } from './page.component';
import { SECRET_GET, SECRET_REVEAL, type SecretPage } from './secret';
import {
  BINARY_SECRET,
  FLUX_SECRET,
  NO_REVEAL_SECRET,
  REVEALED,
  SECRET,
  SECRETS_OFF_SECRET,
  SECRET_FUNCTIONS,
} from './secret.fixtures';

const meta: Meta<KubeSecretPageComponent> = {
  title: 'Kube/Secret',
  component: KubeSecretPageComponent,
};

export default meta;
type Story = StoryObj<KubeSecretPageComponent>;

async function found(root: HTMLElement, selector: string): Promise<HTMLElement> {
  for (let round = 0; round < 100; round++) {
    const match = root.querySelector<HTMLElement>(selector);
    if (match !== null) {
      return match;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${selector} did not appear`);
}

function shown(page: SecretPage, more: Record<string, Envelope> = {}): Story {
  const given = { messages: en, calls: { [SECRET_GET]: okEnvelope(page), ...more } };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(SECRET_FUNCTIONS);
    return mock;
  };
  return {
    decorators: [
      applicationConfig({
        providers: [
          { provide: KeelClient, useFactory: client },
          {
            provide: KEEL_VIEW_CONTEXT,
            useValue: { params: { id: page.object, cluster: page.cluster.id } },
          },
        ],
      }),
      withKeel(given),
    ],
  };
}

function revealing(answer: Envelope): Story {
  return {
    ...shown(SECRET, { [SECRET_REVEAL]: answer }),
    play: async ({ canvasElement }) => {
      (await found(canvasElement, 'button.show')).click();
      await found(canvasElement, 'textarea, .reveal-failed');
    },
  };
}

export const Full: Story = shown(SECRET);

export const BesideList: Story = {
  decorators: [...[shown(SECRET).decorators ?? []].flat(), ...BESIDE],
};

export const ShownValue: Story = revealing(okEnvelope(REVEALED));

export const RevealRefused: Story = revealing(
  errorEnvelope({ code: 'conflict', key: 'kube.object.error.gone' }),
);

export const Binary: Story = shown(BINARY_SECRET);

export const WithoutRight: Story = shown(NO_REVEAL_SECRET);

export const RefusedSecretsOff: Story = shown(SECRETS_OFF_SECRET);

export const ManagedByFlux: Story = shown(FLUX_SECRET);

export const Events: Story = {
  ...shown(SECRET),
  play: async ({ canvasElement }) => {
    await found(canvasElement, '[role="tab"]');
    canvasElement.querySelectorAll<HTMLElement>('[role="tab"]')[1]?.click();
  },
};
