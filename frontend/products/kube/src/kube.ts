import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { CLUSTER_EDIT, CLUSTER_OVERVIEW, KEYS as CLUSTER_KEYS } from './cluster/cluster';
import { KubeClusterComponent } from './cluster/cluster.component';
import { KubeClusterConnectComponent } from './cluster-connect/connect.component';
import { CLUSTER_CREATE } from './cluster-connect/connect';
import { EDIT_TITLE } from './cluster-edit/edit';
import { KubeClusterEditComponent } from './cluster-edit/edit.component';
import { KEYS, WORKLOAD_GET } from './workload/workload';
import { KubeWorkloadComponent } from './workload/workload.component';

export const KUBE_ID = 'kube';

export const KUBE_BRAND = 'KeelKube';

export const KUBE_ICON = 'cloud';

export const KUBE_VIEWS: readonly KeelView[] = [
  { func: CLUSTER_CREATE, component: KubeClusterConnectComponent },
  { func: CLUSTER_EDIT, component: KubeClusterEditComponent, title: EDIT_TITLE },
  { func: CLUSTER_OVERVIEW, component: KubeClusterComponent, title: CLUSTER_KEYS.title },
  { func: WORKLOAD_GET, component: KubeWorkloadComponent, title: KEYS.title },
];

export function provideKeelKube(): EnvironmentProviders {
  return provideKeelViews(KUBE_VIEWS);
}
