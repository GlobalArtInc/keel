import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';

export const KUBE_ID = 'kube';

export const KUBE_BRAND = 'KeelKube';

export const KUBE_ICON = 'cloud';

export const KUBE_VIEWS: readonly KeelView[] = [];

export function provideKeelKube(): EnvironmentProviders {
  return provideKeelViews(KUBE_VIEWS);
}
