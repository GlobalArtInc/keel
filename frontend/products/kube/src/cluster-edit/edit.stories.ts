import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, mergeMessages, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import screen from '../../../../../products/kube/i18n/en.json';
import { CLUSTER_MANIFEST } from '../cluster-connect/connect';
import { CLUSTER_EDIT } from '../cluster/cluster';
import { CLUSTER_EDIT_CHECK, CLUSTER_GET } from './edit';
import { KubeClusterEditComponent } from './edit.component';
import { NAMESPACE_OPTIONS, type ReadMode } from '../shared/namespaces';
import { namespaceOptions } from '../shared/namespaces.fixtures';
import { ANSWER, CONTEXTS, EXAMINED, KUBECONFIG, NARROWED, PEM, STORED } from './edit.fixtures';

const meta: Meta<KubeClusterEditComponent> = {
  title: 'Kube/Edit cluster',
  component: KubeClusterEditComponent,
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: STORED.id } } }],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeClusterEditComponent>;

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

async function pick(root: HTMLElement, field: string, choice: string): Promise<void> {
  (await found(root, `[data-field="${field}"] [data-choice="${choice}"] input`)).click();
}

async function paste(root: HTMLElement, selector: string, text: string): Promise<void> {
  const data = new DataTransfer();
  data.setData('text/plain', text);
  (await found(root, selector)).dispatchEvent(
    new ClipboardEvent('paste', { bubbles: true, clipboardData: data }),
  );
}

async function write(root: HTMLElement, selector: string, value: string): Promise<void> {
  const input = (await found(root, selector)) as HTMLInputElement | HTMLTextAreaElement;
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

function story(
  calls: Record<string, Envelope> = {},
  play?: (root: HTMLElement) => Promise<void>,
): Story {
  const given = {
    messages: mergeMessages(en, screen),
    calls: {
      [CLUSTER_GET]: okEnvelope(STORED),
      [CLUSTER_MANIFEST]: okEnvelope({
        manifest: '',
        applyCommand: 'kubectl apply -f keel-access.yaml',
        tokenCommand: 'kubectl get secret keel-token -n keel-system -o yaml',
      }),
      ...calls,
    },
  };
  const shown: Story = { decorators: [withKeel(given)] };
  if (play) {
    shown.play = ({ canvasElement }) => play(canvasElement);
  }
  return shown;
}

function reading(mode: ReadMode, listed: Envelope): Story {
  return story({
    [CLUSTER_GET]: okEnvelope({ ...STORED, reads: { mode, namespaces: ['logging', 'shop-dev'] } }),
    [NAMESPACE_OPTIONS]: listed,
  });
}

export const Stored: Story = story();

export const ReadsOnlyChosen: Story = reading('only', okEnvelope(namespaceOptions(24)));

export const ReadsAllButChosen: Story = reading('except', okEnvelope(namespaceOptions(24)));

export const ReadsUnlisted: Story = reading(
  'except',
  errorEnvelope({ code: 'forbidden', key: 'keel.error.forbidden' }),
);

export const WithTerminal: Story = story({
  [CLUSTER_GET]: okEnvelope({ ...STORED, terminal: true }),
});

export const NewAuthorityAndToken: Story = story({}, async (root) => {
  await pick(root, 'authority', 'new');
  await write(root, '[data-field="certificate"] textarea', PEM);
  await paste(root, '[data-field="answer"] input', ANSWER);
});

export const KubeconfigContexts: Story = story(
  { [CLUSTER_EDIT_CHECK]: okEnvelope(CONTEXTS) },
  async (root) => {
    await pick(root, 'key', 'file');
    await paste(root, '[data-field="kubeconfig"] input', KUBECONFIG);
    (await found(root, 'button.check')).click();
  },
);

export const RefusedField: Story = story(
  {
    [CLUSTER_EDIT]: errorEnvelope({
      code: 'conflict',
      key: 'kube.cluster.error.exists',
      params: { name: 'staging' },
      fields: [{ path: 'name' }],
    }),
  },
  async (root) => {
    await write(root, '[data-field="name"] input', 'staging');
    (await found(root, 'button.save')).click();
  },
);

export const Checked: Story = story(
  { [CLUSTER_EDIT_CHECK]: okEnvelope(EXAMINED) },
  async (root) => {
    (await found(root, 'button.check')).click();
  },
);

export const CommandAfterNewRights: Story = story(
  { [CLUSTER_EDIT]: okEnvelope(NARROWED) },
  async (root) => {
    await pick(root, 'access', 'view');
    (await found(root, 'button.save')).click();
  },
);

export const CommandWithoutOwnKinds: Story = story(
  { [CLUSTER_EDIT]: okEnvelope({ ...NARROWED, customKnown: false }) },
  async (root) => {
    await pick(root, 'access', 'view');
    (await found(root, 'button.save')).click();
  },
);
