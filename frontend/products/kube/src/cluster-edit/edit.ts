import type { Reach, Rights, Way } from '../cluster-connect/connect';
import { completeReads, sameReads, type Reads } from '../shared/namespaces';

export const CLUSTER_GET = 'kube.cluster.get';
export const CLUSTER_EDIT_CHECK = 'kube.cluster.edit.check';
export const EDIT_TITLE = 'kube.cluster.edit.title';
export const FULL_ROLE = 'cluster-admin';

const SCREEN = 'kube.edit';
const WORDS = 'kube.cluster';

export const EDIT_KEYS = {
  name: `${WORDS}.name`,
  address: `${WORDS}.edit.address`,
  addressHint: `${WORDS}.edit.addressHint`,
  nameHint: `${WORDS}.help.name`,
  authority: `${WORDS}.authority`,
  authorityKeep: `${WORDS}.authority.keep`,
  authorityNew: `${WORDS}.authority.new`,
  authorityUntil: `${WORDS}.edit.authorityUntil`,
  certificate: `${WORDS}.certificate`,
  certificateHint: `${WORDS}.help.certificate`,
  key: `${WORDS}.key`,
  keyKeep: `${WORDS}.key.keep`,
  keyToken: `${WORDS}.edit.keyToken`,
  keyFile: `${WORDS}.edit.keyFile`,
  keyHint: `${WORDS}.help.key`,
  keyNeeded: `${WORDS}.error.new_key`,
  customUnknown: `${WORDS}.rights.custom_unknown`,
  access: `${WORDS}.edit.access`,
  accessHint: `${WORDS}.edit.accessHint`,
  accessView: `${WORDS}.access.view`,
  accessWork: `${WORDS}.access.work`,
  accessFull: `${WORDS}.access.full`,
  scope: `${WORDS}.scope`,
  scopeAll: `${WORDS}.scope.all`,
  scopeNamed: `${SCREEN}.scopeNamed`,
  submit: `${WORDS}.edit.submit`,
  checkOnly: `${WORDS}.edit.checkOnly`,
  saved: `${SCREEN}.saved`,
  removeOld: `${SCREEN}.removeOld`,
  done: `${SCREEN}.done`,
  leaveTitle: `${SCREEN}.leaveTitle`,
  leaveText: `${SCREEN}.leaveText`,
  leaveConfirm: `${SCREEN}.leaveConfirm`,
  leaveStay: `${SCREEN}.leaveStay`,
} as const;

export type Keeping = 'keep' | 'new';

export type KeyChoice = 'keep' | 'token' | 'file';

export interface Connection {
  id: string;
  name: string;
  server: string;
  authorityUntil?: string | null;
  ownAccount: boolean;
  access: Rights;
  scope: Reach;
  namespaces: string[];
  secrets: boolean;
  terminal: boolean;
  reads?: Reads | null;
  state: string;
  version?: string | null;
}

export interface Edited extends Connection {
  notices: string[];
  cleanupCommand: string[];
  manifest: string | null;
  applyCommand: string | null;
  customKnown: boolean | null;
}

export interface Draft {
  choice: KeyChoice;
  authority: Keeping;
  server: string;
  certificate: string;
  answer: string;
  kubeconfig: string;
  context: string;
  access: Rights;
  scope: Reach;
  namespaces: string[];
  secrets: boolean;
  terminal: boolean;
  reads: Reads;
}

export const EDIT_PLACES = [
  'name',
  'server',
  'certificate',
  'key',
  'answer',
  'kubeconfig',
  'context',
  'namespaces',
  'reads',
] as const;

export type EditPlace = (typeof EDIT_PLACES)[number];

export function shownPlaces(draft: Draft): EditPlace[] {
  const shown: Record<EditPlace, boolean> = {
    name: true,
    server: draft.choice !== 'file',
    certificate: draft.authority === 'new',
    key: true,
    answer: draft.choice === 'token',
    kubeconfig: draft.choice === 'file',
    context: draft.choice === 'file',
    namespaces: draft.scope === 'named',
    reads: draft.reads.mode !== 'all',
  };
  return EDIT_PLACES.filter((place) => shown[place]);
}

function wayOf(choice: KeyChoice): Way {
  return choice === 'file' ? 'kubeconfig' : 'account';
}

export function storedReads(stored: Connection): Reads {
  return stored.reads ?? { mode: 'all', namespaces: [] };
}

export function draftParams(stored: Connection, draft: Draft): Record<string, unknown> {
  const params: Record<string, unknown> = {
    id: stored.id,
    authority: draft.authority,
    key: draft.choice === 'keep' ? 'keep' : 'new',
    access: draft.access,
    scope: draft.scope,
    secrets: draft.secrets,
    terminal: draft.terminal,
  };
  if (draft.choice !== 'file') {
    params['server'] = draft.server.trim();
  }
  if (draft.authority === 'new') {
    params['certificate'] = draft.certificate;
  }
  if (draft.choice !== 'keep') {
    params['way'] = wayOf(draft.choice);
  }
  if (draft.choice === 'token') {
    params['answer'] = draft.answer;
  }
  if (draft.choice === 'file') {
    params['kubeconfig'] = draft.kubeconfig;
    if (draft.context !== '') {
      params['context'] = draft.context;
    }
  }
  if (draft.scope === 'named') {
    params['namespaces'] = draft.namespaces;
  }
  if (!sameReads(draft.reads, storedReads(stored))) {
    params['reads'] = draft.reads;
  }
  return params;
}

export function complete(draft: Draft): boolean {
  const needed = [
    ...(draft.choice === 'file' ? [draft.kubeconfig] : [draft.server]),
    ...(draft.choice === 'token' ? [draft.answer] : []),
    ...(draft.authority === 'new' ? [draft.certificate] : []),
  ];
  return needed.every((value) => value.trim() !== '') && completeReads(draft.reads);
}

function sameNames(left: readonly string[], right: readonly string[]): boolean {
  return JSON.stringify([...left].sort()) === JSON.stringify([...right].sort());
}

export function changed(stored: Connection, name: string, draft: Draft): boolean {
  return (
    name !== stored.name ||
    draft.choice !== 'keep' ||
    draft.authority !== 'keep' ||
    draft.server.trim() !== stored.server ||
    draft.access !== stored.access ||
    draft.scope !== stored.scope ||
    draft.secrets !== stored.secrets ||
    draft.terminal !== stored.terminal ||
    !sameReads(draft.reads, storedReads(stored)) ||
    (draft.scope === 'named' && !sameNames(draft.namespaces, stored.namespaces))
  );
}
