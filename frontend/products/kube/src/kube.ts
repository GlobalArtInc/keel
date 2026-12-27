import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { AUTOSCALING_KEYS, AUTOSCALING_OVERVIEW } from './autoscaling/autoscaling';
import { KubeAutoscalingComponent } from './autoscaling/autoscaling.component';
import { CHART_GET, CHART_KEYS } from './charts/chart';
import { KubeChartPageComponent } from './charts/page.component';
import { REPOSITORY_CREATE, REPOSITORY_EDIT, REPOSITORY_KEYS } from './charts/repository';
import { KubeChartRepositoryComponent } from './charts/repository.component';
import { CLUSTER_EDIT, CLUSTER_OVERVIEW, KEYS as CLUSTER_KEYS } from './cluster/cluster';
import { KubeClusterComponent } from './cluster/cluster.component';
import { KubeClusterConnectComponent } from './cluster-connect/connect.component';
import { CLUSTER_CREATE } from './cluster-connect/connect';
import { EDIT_TITLE } from './cluster-edit/edit';
import { KubeClusterEditComponent } from './cluster-edit/edit.component';
import { FLUX_KEYS, FLUX_OVERVIEW } from './flux/flux';
import { KubeFluxComponent } from './flux/flux.component';
import { OBJECT_GET, OBJECT_KEYS } from './object/object';
import { KubeObjectComponent } from './object/object.component';
import { CLUSTER_RIGHTS, RIGHTS_KEYS } from './rights/rights';
import { KubeRightsComponent } from './rights/rights.component';
import { KubeSecretPageComponent } from './secret/page.component';
import { SECRET_GET, SECRET_KEYS } from './secret/secret';
import { CREATE, CREATE_KEYS } from './object-create/create';
import { KubeCreateComponent } from './object-create/create.component';
import { KEYS, WORKLOAD_GET } from './workload/workload';
import { KubeWorkloadComponent } from './workload/workload.component';

export const KUBE_ID = 'kube';

export const KUBE_BRAND = 'KeelKube';

export const KUBE_ICON = 'ship-wheel';

export const KUBE_VIEWS: readonly KeelView[] = [
  { func: CLUSTER_CREATE, component: KubeClusterConnectComponent },
  { func: CLUSTER_EDIT, component: KubeClusterEditComponent, title: EDIT_TITLE },
  { func: CLUSTER_OVERVIEW, component: KubeClusterComponent, title: CLUSTER_KEYS.title },
  { func: WORKLOAD_GET, component: KubeWorkloadComponent, title: KEYS.title, aside: true },
  { func: OBJECT_GET, component: KubeObjectComponent, title: OBJECT_KEYS.title, aside: true },
  { func: CLUSTER_RIGHTS, component: KubeRightsComponent, title: RIGHTS_KEYS.title },
  {
    func: AUTOSCALING_OVERVIEW,
    component: KubeAutoscalingComponent,
    title: AUTOSCALING_KEYS.title,
  },
  { func: FLUX_OVERVIEW, component: KubeFluxComponent, title: FLUX_KEYS.title },
  { func: SECRET_GET, component: KubeSecretPageComponent, title: SECRET_KEYS.title, aside: true },
  { func: CHART_GET, component: KubeChartPageComponent, title: CHART_KEYS.title, aside: true },
  {
    func: REPOSITORY_CREATE,
    component: KubeChartRepositoryComponent,
    title: REPOSITORY_KEYS.addTitle,
  },
  {
    func: REPOSITORY_EDIT,
    component: KubeChartRepositoryComponent,
    title: REPOSITORY_KEYS.editTitle,
  },
  { func: CREATE, component: KubeCreateComponent, title: CREATE_KEYS.title },
];

export function provideKeelKube(): EnvironmentProviders {
  return provideKeelViews(KUBE_VIEWS);
}
