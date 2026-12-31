import type { KeelProduct } from '@globalart/keel/shell';

export const SHELL_PRODUCTS: readonly KeelProduct[] = [
  {
    id: 'demo',
    load: () => import('./chunks/demo').then((chunk) => chunk.provideKeelDemo()),
  },
  {
    id: 'dns',
    load: () => import('./chunks/dns').then((chunk) => chunk.provideKeelDns()),
  },
  {
    id: 'kube',
    load: () => import('./chunks/kube').then((chunk) => chunk.provideKeelKube()),
  },
  {
    id: 'panel',
    load: () => import('./chunks/panel').then((chunk) => chunk.provideKeelPanel()),
  },
  {
    id: 'containers',
    load: () => import('./chunks/containers').then((chunk) => chunk.provideKeelContainers()),
  },
  {
    id: 'guard',
    load: () => import('./chunks/guard').then((chunk) => chunk.provideKeelGuard()),
  },
  {
    id: 'vm',
    load: () => import('./chunks/vm').then((chunk) => chunk.provideKeelVm()),
  },
];
