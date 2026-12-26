import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { CONTAINER_CREATE } from './container-create/create';
import { ContainersCreateComponent } from './container-create/create.component';

export const CONTAINERS_ID = 'containers';

export const CONTAINERS_BRAND = 'KeelContainers';

export const CONTAINERS_ICON = 'boxes';

export const CONTAINERS_VIEWS: readonly KeelView[] = [
  { func: CONTAINER_CREATE, component: ContainersCreateComponent },
];

export function provideKeelContainers(): EnvironmentProviders {
  return provideKeelViews(CONTAINERS_VIEWS);
}
