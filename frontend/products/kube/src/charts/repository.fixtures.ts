import type { FluxRepositories, StoredRepository } from './repository';

export const FLUX_CLUSTER = '01900000-0000-7000-8000-000000000084';

export const FLUX_REPOSITORIES: FluxRepositories = {
  refusal: null,
  items: [
    {
      name: 'platform',
      namespace: 'flux-system',
      kind: 'index',
      url: 'https://charts.example.com',
      added: true,
    },
    {
      name: 'metrics',
      namespace: 'monitoring',
      kind: 'index',
      url: 'https://metrics.example.com/charts',
      added: false,
    },
    {
      name: 'shop',
      namespace: 'shop',
      kind: 'oci',
      url: 'oci://registry.example.com/charts',
      added: false,
    },
  ],
};

export const STORED_REPOSITORY: StoredRepository = {
  id: '01900000-0000-7000-8000-000000000862',
  name: 'shop',
  kind: 'index',
  url: 'https://charts.example.com/shop',
  login: 'keel',
};
