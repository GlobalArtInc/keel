import type { CallError, Event as KeelEvent } from '@globalart/keel/meta';
import type {
  DataKey,
  Label,
  Managed,
  ObjectEvent,
  ObjectPage,
  Offer,
  Owner,
  Part,
  Refusal,
} from '../object/object';

export const SECRET_GET = 'kube.secret.get';
export const SECRET_REVEAL = 'kube.secret.reveal';

export const SECRET_MASKS: readonly string[] = ['kube.secret.*', 'kube.cluster.*'];

export const REVEAL_MS = 60_000;

const OBJECT_CHANGED = 'kube.object.changed';

const VIEW = 'kube.secret.view';

export const SECRET_KEYS = {
  title: `${VIEW}.title`,
  type: `${VIEW}.type`,
  immutable: `${VIEW}.immutable`,
  yes: `${VIEW}.yes`,
  no: `${VIEW}.no`,
  noKeys: `${VIEW}.noKeys`,
  show: `${VIEW}.show`,
  showKey: `${VIEW}.showKey`,
  valueOf: `${VIEW}.valueOf`,
  hide: `${VIEW}.hide`,
  hideKey: `${VIEW}.hideKey`,
  copy: `${VIEW}.copy`,
  copied: `${VIEW}.copied`,
  copyFailed: `${VIEW}.copyFailed`,
} as const;

export interface SecretActions {
  reveal: Offer;
}

export interface SecretPage {
  id: string;
  object: string;
  cluster: ObjectPage['cluster'];
  kind: string;
  name: string;
  namespace: string | null;
  type: string | null;
  immutable: boolean;
  createdAt: string | null;
  refusal: Refusal | null;
  managed: Managed | null;
  owner: Owner | null;
  keys: DataKey[];
  labels: Label[];
  events: ObjectEvent[];
  denied: Part[];
  unread: Part[];
  actions: SecretActions;
}

export interface ObjectsChanged {
  cluster: string;
  kind: string;
  objects: string[];
}

export function changes(event: KeelEvent, object: string): boolean {
  if (event.type !== OBJECT_CHANGED) {
    return false;
  }
  const data = event.data as Partial<ObjectsChanged> | null | undefined;
  return data?.objects?.includes(object) ?? false;
}

export interface Revealed {
  key: string;
  value: string | null;
  binary: boolean;
  bytes: number;
}

export interface ShownValue {
  key: string;
  value: string | null;
}

export interface RevealFailure {
  key: string;
  error: CallError;
}
