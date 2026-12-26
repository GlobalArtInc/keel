import type { ClusterRights } from './rights';

export const OWN: ClusterRights = {
  name: 'production',
  own: true,
  manifest: 'apiVersion: v1\nkind: ServiceAccount\nmetadata:\n  name: keel\n',
  applyCommand: 'kubectl apply -f keel-access.yaml',
  cleanupCommand:
    'kubectl delete rolebindings.rbac.authorization.k8s.io --all-namespaces -l app.kubernetes.io/managed-by=keel',
  customKnown: true,
};

export const WITHOUT_OWN_KINDS: ClusterRights = { ...OWN, customKnown: false };

export const FILE_ACCOUNT: ClusterRights = {
  name: 'staging',
  own: false,
  manifest: null,
  applyCommand: null,
  cleanupCommand: null,
  customKnown: false,
};
