import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { CONTAINER_CREATE } from './container-create/create';
import { ContainersCreateComponent } from './container-create/create.component';
import { CONTAINER_GET, KEYS } from './container/container';
import { ContainersContainerComponent } from './container/container.component';

export const CONTAINERS_ID = 'containers';

export const CONTAINERS_BRAND = 'KeelContainers';

export const CONTAINERS_ICON = 'boxes';

export const CONTAINERS_VIEWS: readonly KeelView[] = [
  { func: CONTAINER_CREATE, component: ContainersCreateComponent },
  { func: CONTAINER_GET, component: ContainersContainerComponent, title: KEYS.title },
];

export function provideKeelContainers(): EnvironmentProviders {
  return provideKeelViews(CONTAINERS_VIEWS);
}
