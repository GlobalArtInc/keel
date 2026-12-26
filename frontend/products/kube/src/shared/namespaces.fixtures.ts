import type { FoundNamespace, NamespaceChoice, NamespaceOptions } from './namespaces';

const NAMED = [
  'billing-prod',
  'billing-stage',
  'cert-manager',
  'data',
  'default',
  'kube-node-lease',
  'kube-public',
  'kube-system',
  'logging',
  'monitoring',
  'shop-dev',
  'shop-prod',
  'shop-test',
];

export function namespaceNames(count: number): string[] {
  return Array.from(
    { length: count },
    (_, index) => NAMED[index] ?? `team-${String(index).padStart(3, '0')}`,
  ).sort();
}

export function namespaceChoices(count: number): NamespaceChoice[] {
  return namespaceNames(count).map((name, index) => ({
    name,
    system: name.startsWith('kube-'),
    note: `${(index * 7) % 64} pods`,
  }));
}

export function namespaceOptions(count: number): NamespaceOptions {
  return {
    data: namespaceChoices(count).map(({ name, system, note }) => ({
      value: name,
      label: name,
      hint: note,
      tag: system ? 'system' : null,
    })),
    more: false,
    total: count,
  };
}

export function foundNamespaces(count: number): FoundNamespace[] {
  return namespaceNames(count).map((name, index) => ({
    name,
    system: name.startsWith('kube-'),
    pods: (index * 7) % 64,
  }));
}
