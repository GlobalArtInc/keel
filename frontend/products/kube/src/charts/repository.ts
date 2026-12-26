import type { Refusal } from '../object/object';

export const REPOSITORY_CREATE = 'kube.chart.repository.create';
export const REPOSITORY_EDIT = 'kube.chart.repository.edit';
export const REPOSITORY_GET = 'kube.chart.repository.get';
export const REPOSITORY_LIST = 'kube.chart.repository.list';
export const CHART_FLUX = 'kube.chart.flux';

const VIEW = 'kube.chart.repository.view';

export const REPOSITORY_KEYS = {
  addTitle: `${VIEW}.addTitle`,
  editTitle: `${VIEW}.editTitle`,
  type: `${VIEW}.type`,
  index: `${VIEW}.index`,
  oci: `${VIEW}.oci`,
  typeHint: `${VIEW}.typeHint`,
  name: `${VIEW}.name`,
  address: `${VIEW}.address`,
  indexHint: `${VIEW}.indexHint`,
  ociHint: `${VIEW}.ociHint`,
  credentials: `${VIEW}.credentials`,
  login: `${VIEW}.login`,
  password: `${VIEW}.password`,
  credentialsHint: `${VIEW}.credentialsHint`,
  keepHint: `${VIEW}.keepHint`,
  hostHint: `${VIEW}.hostHint`,
  retypeHint: `${VIEW}.retypeHint`,
  cancel: `${VIEW}.cancel`,
  add: `${VIEW}.add`,
  save: `${VIEW}.save`,
  flux: `${VIEW}.flux`,
  fluxFailed: `${VIEW}.fluxFailed`,
  namespace: `${VIEW}.namespace`,
  added: `${VIEW}.added`,
  addToKeel: `${VIEW}.addToKeel`,
  addChart: `${VIEW}.addChart`,
  actions: `${VIEW}.actions`,
} as const;

export type RepositoryKind = 'index' | 'oci';

export interface StoredRepository {
  id: string;
  name: string;
  kind: RepositoryKind;
  url: string;
  login: string | null;
}

export interface FluxCluster {
  id: string;
  name: string;
}

export interface FluxRepository {
  name: string;
  namespace: string;
  object: string;
  kind: RepositoryKind;
  url: string;
  added: boolean;
}

export interface FluxRepositories {
  cluster: FluxCluster;
  refusal: Refusal | null;
  items: FluxRepository[];
  total: number;
  more: boolean;
}

export const CREATE_PLACES = ['kind', 'name', 'url', 'login', 'password'] as const;

export const EDIT_PLACES = ['name', 'url', 'login', 'password'] as const;

export type RepositoryPlace = (typeof CREATE_PLACES)[number];

export function hostOf(url: string): string | null {
  try {
    return new URL(url.trim()).host;
  } catch {
    return null;
  }
}
