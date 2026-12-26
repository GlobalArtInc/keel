import { inject, provideAppInitializer, type EnvironmentProviders } from '@angular/core';
import { KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from } from 'rxjs';
import en from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import { CONTAINER_GET, type ContainerPage } from './container';
import { ContainersContainerComponent } from './container.component';
import { FOREIGN, HEALTHY, LOG_LINES, SILENT, VIOLATOR } from './container.fixtures';

const meta: Meta<ContainersContainerComponent> = {
  title: 'Containers/Container',
  component: ContainersContainerComponent,
};

export default meta;
type Story = StoryObj<ContainersContainerComponent>;

function shown(page: ContainerPage, own: EnvironmentProviders[] = []): Story {
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } }, ...own],
      }),
      withKeel({ messages: en, calls: { [CONTAINER_GET]: okEnvelope(page) } }),
    ],
  };
}

export const Healthy: Story = shown(HEALTHY);

export const Violator: Story = shown(VIOLATOR);

export const Foreign: Story = shown(FOREIGN);

export const SilentServer: Story = shown(SILENT);

const FED = provideAppInitializer(() => {
  inject(KeelClient).stream = () => concat(from(LOG_LINES), NEVER);
});

export const Log: Story = {
  ...shown(HEALTHY, [FED]),
  play: ({ canvasElement }) => {
    canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')[1]?.click();
  },
};
