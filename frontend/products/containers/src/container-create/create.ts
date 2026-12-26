import type { KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';

export const CONTAINER_CREATE = 'containers.container.create';
export const CONTAINER_LIST = 'containers.container.list';
export const VOLUME_LIST = 'containers.volume.list';
export const NETWORK_OPTIONS = 'containers.network.options';

export const ROWS_MAX = 256;
export const VOLUMES_PAGE = 200;
export const NETWORKS_PAGE = 100;

export const TOO_MANY_ERROR = 'containers.container.error.too_many';
export const TARGET_ERROR = 'containers.container.error.target';

const FIELD = 'containers.container';
const SCREEN = 'containers.container.new';

export const KEYS = {
  title: 'containers.container.create.title',
  submit: 'containers.container.create.submit',
  pageContainer: `${FIELD}.page.container`,
  pageAccess: `${FIELD}.page.access`,
  pageSettings: `${FIELD}.page.settings`,
  pageFiles: `${FIELD}.page.files`,
  pageLimits: `${FIELD}.page.limits`,
  image: `${FIELD}.image`,
  imageHint: 'containers.image.hint.reference',
  name: `${FIELD}.name`,
  nameHint: `${FIELD}.hint.name`,
  port: `${FIELD}.port`,
  portHint: `${FIELD}.hint.port`,
  portLocal: `${SCREEN}.port_local`,
  serverPort: `${FIELD}.serverPort`,
  serverPortHint: `${FIELD}.hint.server_port`,
  network: `${FIELD}.network`,
  networkHint: `${SCREEN}.network_hint`,
  networkOwn: `${SCREEN}.own_network`,
  networksUnlisted: `${SCREEN}.networks_unlisted`,
  variables: `${FIELD}.variables`,
  variablesHint: `${FIELD}.hint.variables`,
  variableName: `${FIELD}.variables.name`,
  variableValue: `${FIELD}.variables.value`,
  addVariable: `${SCREEN}.add_variable`,
  secrets: `${FIELD}.secrets`,
  secretsHint: `${FIELD}.hint.secrets`,
  secretName: `${FIELD}.secrets.name`,
  secretValue: `${FIELD}.secrets.value`,
  addSecret: `${SCREEN}.add_secret`,
  volumes: `${FIELD}.volumes`,
  volumesHint: `${FIELD}.hint.volumes`,
  volumeName: `${FIELD}.volumes.name`,
  volumeTarget: `${FIELD}.volumes.target`,
  readOnly: `${FIELD}.volumes.readOnly`,
  addVolume: `${SCREEN}.add_volume`,
  volumeNew: `${SCREEN}.volume_new`,
  volumeChoose: `${SCREEN}.volume_choose`,
  volumesUnlisted: `${SCREEN}.volumes_unlisted`,
  removeRow: `${SCREEN}.remove_row`,
  memory: `${SCREEN}.memory`,
  mib: `${SCREEN}.mib`,
  memoryHint: `${FIELD}.hint.memory`,
  cpu: `${SCREEN}.cpu`,
  cores: `${SCREEN}.cores`,
  cpuHint: `${FIELD}.hint.cpu`,
  restart: `${FIELD}.restart`,
  restartAlways: `${FIELD}.restart.always`,
  restartOnFailure: `${FIELD}.restart.on-failure`,
  restartNo: `${FIELD}.restart.no`,
  appears: `${SCREEN}.appears`,
  itemContainer: `${SCREEN}.item.container`,
  itemVolume: `${SCREEN}.item.volume`,
  itemVolumeMaybe: `${SCREEN}.item.volume_maybe`,
  itemNetwork: `${SCREEN}.item.network`,
  itemNetworkMaybe: `${SCREEN}.item.network_maybe`,
  nameless: `${SCREEN}.error.nameless`,
  volumeless: `${SCREEN}.error.volume`,
  cancel: `${SCREEN}.cancel`,
  leaveTitle: `${SCREEN}.leave.title`,
  leaveText: `${SCREEN}.leave.text`,
  leaveConfirm: `${SCREEN}.leave.confirm`,
  leaveStay: `${SCREEN}.leave.stay`,
} as const;

export type Restart = 'always' | 'on-failure' | 'no';

export type PairList = 'variables' | 'secrets';

export type RowList = PairList | 'volumes';

export type Section = 'container' | 'access' | 'settings' | 'files' | 'limits';

export interface Pair {
  name: string;
  value: string;
}

export interface Mount {
  name: string;
  target: string;
  readOnly: boolean;
}

export interface NewContainer {
  image: string;
  name: string;
  network?: string;
  port?: number;
  serverPort?: number;
  variables: Pair[];
  secrets: Pair[];
  volumes: Mount[];
  memory?: number;
  cpu?: number;
  restart: Restart;
}

export type Listing<T> =
  { phase: 'loading' } | { phase: 'ready'; rows: T[] } | { phase: 'failed'; reason: string };

export interface RowPath {
  list: RowList;
  index: number | null;
  part: string | null;
}

const ROW_PATH = /^(variables|secrets|volumes)(?:\[(\d+)\](?:\.(\w+))?)?$/;

export function rowPathOf(path: string): RowPath | null {
  const found = ROW_PATH.exec(path);
  if (found === null) {
    return null;
  }
  const [, list, index, part] = found;
  return {
    list: list as RowList,
    index: index === undefined ? null : Number(index),
    part: part ?? null,
  };
}

function unquoted(value: string): string {
  const quote = value[0];
  const quoted = value.length > 1 && (quote === '"' || quote === "'") && value.endsWith(quote);
  return quoted ? value.slice(1, -1) : value;
}

export function pastedPairs(text: string): Pair[] | null {
  if (!/[\r\n]/.test(text)) {
    return null;
  }
  const lines = text
    .split(/\r\n|\r|\n/)
    .map((line) => line.trim())
    .filter((line) => line !== '' && !line.startsWith('#'));
  if (!lines.some((line) => line.includes('='))) {
    return null;
  }
  return lines.map((line) => {
    const at = line.indexOf('=');
    return at < 0
      ? { name: line, value: '' }
      : { name: line.slice(0, at).trim(), value: unquoted(line.slice(at + 1).trim()) };
  });
}

export async function answerOf<T>(
  client: KeelClient,
  func: string,
  params: object,
  idempotencyKey?: string,
): Promise<Envelope<T>> {
  const options = idempotencyKey === undefined ? {} : { idempotencyKey };
  return firstValueFrom(client.call<T>(func, params, options)).catch(
    (error: unknown): Envelope<T> => ({ ok: false, error: unreachable(error) }),
  );
}
