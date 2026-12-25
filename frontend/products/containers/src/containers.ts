import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';

export const CONTAINERS_ID = 'containers';

export const CONTAINERS_BRAND = 'KeelContainers';

export const CONTAINERS_ICON = 'boxes';

export const CONTAINERS_VIEWS: readonly KeelView[] = [];

export function provideKeelContainers(): EnvironmentProviders {
  return provideKeelViews(CONTAINERS_VIEWS);
}
