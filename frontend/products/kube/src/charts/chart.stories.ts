import { KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { keelStoryClient, mergeMessages, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import charts from '../../../../../products/kube/crates/kube-chart-store/i18n/en.json';
import { BESIDE } from '../shared/beside-story.fixtures';
import { CHART_GET, type ChartPage } from './chart';
import {
  CHART,
  CHART_FUNCTIONS,
  CHOSEN_CHART,
  DEPRECATED_CHART,
  LOCKED_CHART,
  LOCKED_REGISTRY_CHART,
  LONG_CHART,
  NAMESAKES_CHART,
  NOT_INSTALLED_CHART,
  PARTLY_READ_CHART,
  REFUSED_CHART,
  UNREAD_CHART,
} from './chart.fixtures';
import { KubeChartPageComponent } from './page.component';

const meta: Meta<KubeChartPageComponent> = {
  title: 'Kube/Chart',
  component: KubeChartPageComponent,
};

const MESSAGES = mergeMessages(en, charts);

export default meta;
type Story = StoryObj<KubeChartPageComponent>;

function shown(page: ChartPage): Story {
  const given = { messages: MESSAGES, calls: { [CHART_GET]: okEnvelope(page) } };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(CHART_FUNCTIONS);
    return mock;
  };
  return {
    decorators: [
      applicationConfig({
        providers: [
          { provide: KeelClient, useFactory: client },
          {
            provide: KEEL_VIEW_CONTEXT,
            useValue: { params: { id: page.chart.id, cluster: page.cluster?.id } },
          },
        ],
      }),
      withKeel(given),
    ],
  };
}

export const Full: Story = shown(CHART);

export const BesideList: Story = {
  decorators: [...[shown(CHART).decorators ?? []].flat(), ...BESIDE],
};

export const Deprecated: Story = shown(DEPRECATED_CHART);

export const Namesakes: Story = shown(NAMESAKES_CHART);

export const NotInstalled: Story = shown(NOT_INSTALLED_CHART);

export const PartlyRead: Story = shown(PARTLY_READ_CHART);

export const ChosenNamespaces: Story = shown(CHOSEN_CHART);

export const Unread: Story = shown(UNREAD_CHART);

export const Locked: Story = shown(LOCKED_CHART);

export const LockedRegistry: Story = shown(LOCKED_REGISTRY_CHART);

export const Refused: Story = shown(REFUSED_CHART);

export const LongNames: Story = shown(LONG_CHART);
