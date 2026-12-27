import { inject, provideAppInitializer, type EnvironmentProviders } from '@angular/core';
import { KeelClient, KeelDescriptors } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { mergeMessages, okEnvelope, pageEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from } from 'rxjs';
import en from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import publish from '../../../../../products/containers/crates/containers-publish/i18n/en.json';
import {
  CONTAINER_GET,
  PUBLICATION_LIST,
  type ContainerPage,
  type PublicationRow,
} from './container';
import { ContainersContainerComponent } from './container.component';
import {
  FOREIGN,
  HEALTHY,
  HOSTING_OFF_ROWS,
  LOG_LINES,
  PENDING_ROW,
  PUBLICATION_DESCRIPTOR,
  PUBLISHED_ROW,
  SHOP,
  SILENT,
  UNPUBLISHED_ROW,
  VIOLATOR,
  WAITING_ROW,
} from './container.fixtures';

const meta: Meta<ContainersContainerComponent> = {
  title: 'Containers/Container',
  component: ContainersContainerComponent,
};

export default meta;
type Story = StoryObj<ContainersContainerComponent>;

const DESCRIBED = provideAppInitializer(() => {
  inject(KeelDescriptors).take([PUBLICATION_DESCRIPTOR]);
});

function shown(
  page: ContainerPage,
  own: EnvironmentProviders[] = [],
  rows: PublicationRow[] = [],
): Story {
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } }, ...own],
      }),
      withKeel({
        messages: mergeMessages(en, publish),
        calls: {
          [CONTAINER_GET]: okEnvelope(page),
          [PUBLICATION_LIST]: pageEnvelope(rows),
        },
      }),
    ],
  };
}

export const Healthy: Story = shown(HEALTHY);

export const Violator: Story = shown(VIOLATOR);

export const Foreign: Story = shown(FOREIGN);

export const SilentServer: Story = shown(SILENT);

const UNSTACKED: ContainerPage = { ...SHOP, project: null };

function publications(...rows: PublicationRow[]): Story {
  return shown(UNSTACKED, [DESCRIBED], rows);
}

export const Published: Story = publications(PUBLISHED_ROW, UNPUBLISHED_ROW);

export const CertificatePending: Story = publications(PENDING_ROW, UNPUBLISHED_ROW);

export const PublicationWaiting: Story = publications(PUBLISHED_ROW, UNPUBLISHED_ROW, WAITING_ROW);

export const HostingOff: Story = publications(...HOSTING_OFF_ROWS);

const FED = provideAppInitializer(() => {
  inject(KeelClient).stream = () => concat(from(LOG_LINES), NEVER);
});

export const Log: Story = {
  ...shown(HEALTHY, [FED]),
  play: ({ canvasElement }) => {
    canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')[1]?.click();
  },
};
