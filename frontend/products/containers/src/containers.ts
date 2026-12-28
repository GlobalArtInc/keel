import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { CONTAINER_CREATE } from './container-create/create';
import { ContainersCreateComponent } from './container-create/create.component';
import { CONTAINER_GET, KEYS } from './container/container';
import { ContainersContainerComponent } from './container/container.component';
import { KEYS as SERVER_KEYS, SERVER_CREATE } from './server-connect/connect';
import { ContainersServerConnectComponent } from './server-connect/connect.component';
import { KEYS as STACK_KEYS, STACK_GET, STACK_SAVE } from './stack/stack';
import { ContainersStackComponent } from './stack/stack.component';

export const CONTAINERS_ID = 'containers';

export const CONTAINERS_BRAND = 'KeelContainers';

export const CONTAINERS_ICON = 'boxes';

export const CONTAINERS_VIEWS: readonly KeelView[] = [
  { func: CONTAINER_CREATE, component: ContainersCreateComponent },
  { func: CONTAINER_GET, component: ContainersContainerComponent, title: KEYS.title },
  { func: STACK_SAVE, component: ContainersStackComponent, title: STACK_KEYS.newTitle },
  { func: STACK_GET, component: ContainersStackComponent, title: STACK_KEYS.pageTitle },
  { func: SERVER_CREATE, component: ContainersServerConnectComponent, title: SERVER_KEYS.title },
];

export function provideKeelContainers(): EnvironmentProviders {
  return provideKeelViews(CONTAINERS_VIEWS);
}
