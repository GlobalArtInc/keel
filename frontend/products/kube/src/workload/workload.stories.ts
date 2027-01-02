import { KeelClient } from '@globalart/keel/client';
import type { Envelope, LogLine } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { Observable } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { BESIDE, BESIDE_WIDE } from '../shared/beside-story.fixtures';
import { WORKLOAD_GET, type LogAsk, type WorkloadPage } from './workload';
import { KubeWorkloadComponent, type WorkloadTab } from './workload.component';
import {
  CHECKED,
  HEALTHY,
  MANAGED,
  OPENED,
  PARTIAL,
  POD_LINES,
  RISKY_CHECKED,
  SILENT,
  TROUBLED,
} from './workload.fixtures';
import { WORKLOAD_YAML, WORKLOAD_YAML_CHECK } from './yaml';

const meta: Meta<KubeWorkloadComponent> = {
  title: 'Kube/Workload',
  component: KubeWorkloadComponent,
  decorators: [
    applicationConfig({
      providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: HEALTHY.id } } }],
    }),
  ],
};

export default meta;
type Story = StoryObj<KubeWorkloadComponent>;

function shown(page: WorkloadPage, tab: WorkloadTab = 'overview'): Story {
  return {
    decorators: [withKeel({ messages: en, calls: { [WORKLOAD_GET]: okEnvelope(page) } })],
    play: ({ canvasElement }) => {
      if (tab !== 'overview') {
        const tabs = canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]');
        tabs[['overview', 'pods', 'logs', 'yaml', 'versions'].indexOf(tab)]?.click();
      }
    },
  };
}

export const Healthy: Story = shown(HEALTHY);

function besideList(page: WorkloadPage, place = BESIDE): Story {
  return { decorators: [...[shown(page).decorators ?? []].flat(), ...place] };
}

const KEPT_BY_FLUX: WorkloadPage = { ...HEALTHY, manager: MANAGED.manager };

export const BesideList: Story = besideList(HEALTHY);

export const BesideListManaged: Story = besideList(KEPT_BY_FLUX);

export const BesideListWide: Story = besideList(KEPT_BY_FLUX, BESIDE_WIDE);

export const BesideListTroubled: Story = besideList(MANAGED, BESIDE_WIDE);

export const Troubled: Story = shown(TROUBLED);

export const Managed: Story = shown(MANAGED);

export const SilentCluster: Story = shown(SILENT);

export const PartialAnswer: Story = shown(PARTIAL);

export const Log: Story = shown(TROUBLED, 'logs');

function speaking(page: WorkloadPage): KeelClient {
  const client = keelStoryClient({ messages: en, calls: { [WORKLOAD_GET]: okEnvelope(page) } });
  client.stream = (_func, params) =>
    new Observable<LogLine>((subscriber) => {
      POD_LINES[(params as LogAsk).pod]?.forEach((line) => subscriber.next(line));
    });
  return client;
}

export const LogAllPods: Story = {
  ...shown(HEALTHY, 'logs'),
  decorators: [
    applicationConfig({
      providers: [{ provide: KeelClient, useFactory: () => speaking(HEALTHY) }],
    }),
    ...[shown(HEALTHY).decorators ?? []].flat(),
  ],
};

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

function yaml(page: WorkloadPage, check: Envelope | null = null): Story {
  return {
    decorators: [
      withKeel({
        messages: en,
        calls: {
          [WORKLOAD_GET]: okEnvelope(page),
          [WORKLOAD_YAML]: okEnvelope(OPENED),
          ...(check === null ? {} : { [WORKLOAD_YAML_CHECK]: check }),
        },
      }),
    ],
    play: async ({ canvasElement }) => {
      (await found(canvasElement, 'button.edit-yaml')).click();
      const editor = await found(canvasElement, '.cm-content');
      if (check !== null) {
        editor.focus();
        document.execCommand('insertText', false, '# edited\n');
        (await found(canvasElement, 'button.check-change')).click();
      }
    },
  };
}

export const Yaml: Story = yaml(HEALTHY);

export const YamlChecked: Story = yaml(HEALTHY, okEnvelope(CHECKED));

export const YamlManaged: Story = yaml(MANAGED, okEnvelope(CHECKED));

export const YamlRisks: Story = yaml(MANAGED, okEnvelope(RISKY_CHECKED));

export const YamlLineError: Story = yaml(
  HEALTHY,
  errorEnvelope({
    code: 'validation',
    key: 'kube.workload.error.yaml_syntax',
    params: { line: 7 },
  }),
);

export const YamlObjectChanged: Story = yaml(
  HEALTHY,
  errorEnvelope({ code: 'conflict', key: 'kube.workload.error.yaml_changed', params: {} }),
);
