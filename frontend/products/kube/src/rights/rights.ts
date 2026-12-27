export const CLUSTER_RIGHTS = 'kube.cluster.rights';

const WORDS = 'kube.cluster.rights';

export const RIGHTS_KEYS = {
  title: `${WORDS}.title`,
  why: `${WORDS}.why`,
  foreign: `${WORDS}.foreign`,
  checked: `${WORDS}.checked`,
  customUnknown: `${WORDS}.custom_unknown`,
  cleanup: `${WORDS}.cleanup`,
  cleanupHint: `${WORDS}.cleanup_hint`,
} as const;

export interface ClusterRights {
  name: string;
  own: boolean;
  manifest: string | null;
  applyCommand: string | null;
  cleanupCommand?: string | null;
  customKnown: boolean;
}

export interface Rechecked {
  id: string;
  state: string;
  answered: boolean;
  reason: string | null;
  notices: string[];
}
