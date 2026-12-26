import { inject } from '@angular/core';
import { KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { mergeMessages, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import screen from '../../../../../products/kube/i18n/en.json';
import { foundNamespaces } from '../shared/namespaces.fixtures';
import { CLUSTER_CHECK, CLUSTER_MANIFEST } from './connect';
import { KubeClusterConnectComponent } from './connect.component';

const meta: Meta<KubeClusterConnectComponent> = {
  title: 'Kube/Connect cluster',
  component: KubeClusterConnectComponent,
  decorators: [
    applicationConfig({
      providers: [
        {
          provide: KEEL_VIEW_CONTEXT,
          useFactory: () => ({ params: {}, client: inject(KeelClient) }),
        },
      ],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeClusterConnectComponent>;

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

export const ReadsAfterCheck: Story = {
  decorators: [
    withKeel({
      messages: mergeMessages(en, screen),
      calls: {
        [CLUSTER_MANIFEST]: okEnvelope({
          manifest: '',
          applyCommand: 'kubectl apply -f keel-access.yaml',
          tokenCommand: 'kubectl -n keel-access get secret keel -o yaml',
        }),
        [CLUSTER_CHECK]: okEnvelope({
          server: 'https://198.51.100.80:6443',
          contexts: [],
          checks: [
            {
              check: 'answers',
              namespace: null,
              result: 'yes',
              reason: null,
              version: '1.33.6',
            },
          ],
          found: { nodes: 2, workloads: 14, managers: [], namespaces: foundNamespaces(9) },
        }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    (await found(canvasElement, 'button.run')).click();
    (await found(canvasElement, '[data-choice="only"] input')).click();
  },
};

export const TerminalChosen: Story = {
  decorators: [
    withKeel({
      messages: mergeMessages(en, screen),
      calls: {
        [CLUSTER_MANIFEST]: okEnvelope({
          manifest: '',
          applyCommand: 'kubectl apply -f keel-access.yaml',
          tokenCommand: 'kubectl -n keel-access get secret keel -o yaml',
        }),
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    (await found(canvasElement, '[data-field="terminal"] input')).click();
  },
};
