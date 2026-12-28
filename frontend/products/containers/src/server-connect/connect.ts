export const SERVER_CREATE = 'containers.server.create';
export const SERVER_INVITE = 'containers.server.invite';
export const SERVER_APPROVE = 'containers.server.approve';
export const SERVER_REJECT = 'containers.server.reject';
export const SERVER_LIST = 'containers.server.list';
export const NODE_GET = 'cluster.node.get';

export const NAME_MAX = 64;
export const POLL_MS = 3000;

const SCREEN = 'containers.server.connect';

export const KEYS = {
  title: `${SCREEN}.title`,
  stepName: `${SCREEN}.step.name`,
  stepCommand: `${SCREEN}.step.command`,
  stepConfirm: `${SCREEN}.step.confirm`,
  name: `${SCREEN}.name`,
  submit: `${SCREEN}.submit`,
  cancel: `${SCREEN}.cancel`,
  runTitle: `${SCREEN}.run_title`,
  command: `${SCREEN}.command`,
  commandHint: `${SCREEN}.command_hint`,
  copyCommand: `${SCREEN}.copy_command`,
  key: `${SCREEN}.key`,
  keyHint: `${SCREEN}.key_hint`,
  keyUsed: `${SCREEN}.key_used`,
  keyExpired: `${SCREEN}.key_expired`,
  copyKey: `${SCREEN}.copy_key`,
  waitingTitle: `${SCREEN}.waiting_title`,
  waitingText: `${SCREEN}.waiting_text`,
  answeredTitle: `${SCREEN}.answered_title`,
  fingerprintText: `${SCREEN}.fingerprint_text`,
  fingerprintHint: `${SCREEN}.fingerprint_hint`,
  approve: `${SCREEN}.approve`,
  reject: `${SCREEN}.reject`,
  foundTitle: `${SCREEN}.found_title`,
  foundNote: `${SCREEN}.found_note`,
  address: `${SCREEN}.address`,
  system: `${SCREEN}.system`,
  arch: `${SCREEN}.arch`,
  version: `${SCREEN}.version`,
  expiredTitle: `${SCREEN}.expired_title`,
  expiredText: `${SCREEN}.expired_text`,
  reissue: `${SCREEN}.reissue`,
  delete: `${SCREEN}.delete`,
  rejectedTitle: `${SCREEN}.rejected_title`,
  rejectedRemoved: `${SCREEN}.rejected_removed`,
  rejectedKept: `${SCREEN}.rejected_kept`,
  connected: `${SCREEN}.connected`,
} as const;

export interface Invitation {
  id: string;
  node: string;
  key: string;
  command: string;
  expiresAt: string;
}

export interface ServerFacts {
  name: string;
  os: string;
  version: string;
  arch: string;
}

export interface JoinRequest {
  fingerprint: string | null;
  fingerprintShown: string | null;
  server: ServerFacts | null;
  address: string | null;
  expiresAt: string;
}

export interface NodeCard {
  approvedAt: string | null;
  waits?: boolean;
  request: JoinRequest | null;
}

export interface Rejection {
  id: string;
  removed: boolean;
}

export interface Answer {
  fingerprint: string;
  shown: string;
  server: ServerFacts | null;
  address: string | null;
}

export type Stage =
  | { step: 'name' }
  | { step: 'waiting'; invitation: Invitation }
  | { step: 'answered'; invitation: Invitation; answer: Answer }
  | { step: 'expired'; invitation: Invitation }
  | { step: 'rejected'; removed: boolean };

export function answerIn(card: NodeCard): Answer | null {
  const request = card.request;
  if (card.waits !== true || !request?.fingerprint || !request.fingerprintShown) {
    return null;
  }
  return {
    fingerprint: request.fingerprint,
    shown: request.fingerprintShown,
    server: request.server,
    address: request.address,
  };
}
