import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { KubeClusterConnectComponent } from './cluster-connect/connect.component';
import { CLUSTER_CREATE } from './cluster-connect/connect';

export const KUBE_ID = 'kube';

export const KUBE_BRAND = 'KeelKube';

export const KUBE_ICON = 'cloud';

export const KUBE_VIEWS: readonly KeelView[] = [
  { func: CLUSTER_CREATE, component: KubeClusterConnectComponent },
];

export function provideKeelKube(): EnvironmentProviders {
  return provideKeelViews(KUBE_VIEWS);
}
