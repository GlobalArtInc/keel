import { KeelClient } from '@globalart/keel/client';
import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from, of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { OBJECT_GET, OBJECT_YAML, type ObjectPage } from './object';
import { KubeObjectComponent, type ObjectTab } from './object.component';
import {
  ABSENT,
  CLOSED_YAML,
  CONFIG_MAP,
  EMPTY,
  FOREIGN,
  INGRESS,
  LOG_LINES,
  LONG,
  OBJECT_FUNCTIONS,
  OPENED_OBJECT,
  OUTDATED,
  OUTSIDE,
  PARTIAL,
  POD,
  SECRETS_OFF,
  SERVICE,
  SILENT,
} from './object.fixtures';

const meta: Meta<KubeObjectComponent> = {
  title: 'Kube/Object',
  component: KubeObjectComponent,
};

export default meta;
type Story = StoryObj<KubeObjectComponent>;

const TAB_ORDER: readonly ObjectTab[] = ['overview', 'yaml', 'events', 'logs'];

async function tabsOf(root: HTMLElement): Promise<NodeListOf<HTMLButtonElement>> {
  for (let round = 0; round < 100; round++) {
    const tabs = root.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    if (tabs.length > 0) {
      return tabs;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error('the tabs did not appear');
}

function shown(page: ObjectPage, tab: ObjectTab = 'overview'): Story {
  const calls: Record<string, Envelope> = {
    [OBJECT_GET]: okEnvelope(page),
    [OBJECT_YAML]: okEnvelope(OPENED_OBJECT),
  };
  const given = { messages: en, calls };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(OBJECT_FUNCTIONS);
    mock.stream = () => concat(from(LOG_LINES), NEVER);
    return mock;
  };
  const story: Story = {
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
  if (tab !== 'overview') {
    story.play = async ({ canvasElement }) => {
      (await tabsOf(canvasElement))[TAB_ORDER.indexOf(tab)]?.click();
    };
  }
  return story;
}

export const Pod: Story = shown(POD);

export const Service: Story = shown(SERVICE);

export const ConfigMap: Story = shown(CONFIG_MAP);

export const Ingress: Story = shown(INGRESS);

export const Empty: Story = shown(EMPTY);

export const LongNames: Story = shown(LONG);

export const PartialAnswer: Story = shown(PARTIAL);

export const PartialEvents: Story = shown(PARTIAL, 'events');

export const Events: Story = shown(POD, 'events');

export const Log: Story = shown(POD, 'logs');

export const Yaml: Story = shown(CONFIG_MAP, 'yaml');

export const YamlReadOnly: Story = shown(POD, 'yaml');

export const YamlClosed: Story = shown(CLOSED_YAML, 'yaml');

export const RefusedOutdated: Story = shown(OUTDATED);

export const RefusedForeign: Story = shown(FOREIGN);

export const RefusedOutside: Story = shown(OUTSIDE);

export const RefusedSecretsOff: Story = shown(SECRETS_OFF);

export const RefusedAbsent: Story = shown(ABSENT);

export const RefusedSilent: Story = shown(SILENT);
