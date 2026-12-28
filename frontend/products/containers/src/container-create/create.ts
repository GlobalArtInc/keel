import type { KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';

export const CONTAINER_CREATE = 'containers.container.create';
export const CONTAINER_LIST = 'containers.container.list';
export const VOLUME_LIST = 'containers.volume.list';
export const NETWORK_OPTIONS = 'containers.network.options';
export const SERVER_DEFAULTS = 'containers.server.defaults';
export const SERVER_OPTIONS = 'containers.server.options';

export const ROWS_MAX = 256;
export const FILES_MAX = 64;
export const FILE_BYTES_MAX = 256 << 10;
export const TOTAL_BYTES_MAX = 768 << 10;
export const VOLUMES_PAGE = 200;
export const NETWORKS_PAGE = 100;

export const TOO_MANY_ERROR = 'containers.container.error.too_many';
export const TARGET_ERROR = 'containers.container.error.target';
export const NAME_ERROR = 'containers.container.error.variable';
export const FILE_NAME_ERROR = 'containers.container.file.error.name';
export const FILE_LARGE_ERROR = 'containers.container.file.error.large';
export const FILE_TOTAL_ERROR = 'containers.container.file.error.total';

export const VARIABLE_NAME = /^[A-Za-z_][A-Za-z0-9_.-]{0,127}$/;
export const FILE_NAME = /^[A-Za-z0-9._-]{1,63}$/;
export const MEMORY_MIN = 6;
export const MEMORY_MAX = 1 << 24;
export const CPU_MIN = 0.01;
export const CPU_MAX = 1024;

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
  server: `${FIELD}.server`,
  image: `${FIELD}.image`,
  imageHint: 'containers.image.hint.reference',
  name: `${FIELD}.name`,
  nameHint: `${FIELD}.hint.name`,
  port: `${FIELD}.port`,
  portHint: `${FIELD}.hint.port`,
  portLocal: `${SCREEN}.port_local`,
  portPanel: `${SCREEN}.port_panel`,
  serverPort: `${FIELD}.serverPort`,
  serverPortHint: `${FIELD}.hint.server_port`,
  network: `${FIELD}.network`,
  networkHint: `${SCREEN}.network_hint`,
  networkOwn: `${SCREEN}.own_network`,
  networksUnlisted: `${SCREEN}.networks_unlisted`,
  variables: `${FIELD}.variables`,
  variablesHint: `${FIELD}.hint.variables`,
  variableName: `${SCREEN}.label.variable_name`,
  variableValue: `${SCREEN}.label.variable_value`,
  removeVariable: `${SCREEN}.label.remove_variable`,
  addVariable: `${SCREEN}.add_variable`,
  secrets: `${FIELD}.secrets`,
  secretsHint: `${FIELD}.hint.secrets`,
  secretName: `${SCREEN}.label.secret_name`,
  secretValue: `${SCREEN}.label.secret_value`,
  removeSecret: `${SCREEN}.label.remove_secret`,
  showSecret: `${SCREEN}.label.show_secret`,
  hideSecret: `${SCREEN}.label.hide_secret`,
  severalLines: `${SCREEN}.several_lines`,
  addSecret: `${SCREEN}.add_secret`,
  volumes: `${FIELD}.volumes`,
  volumesHint: `${FIELD}.hint.volumes`,
  volumeName: `${SCREEN}.label.volume_name`,
  volumeTarget: `${SCREEN}.label.volume_target`,
  volumeReadOnly: `${SCREEN}.label.volume_read_only`,
  removeVolume: `${SCREEN}.label.remove_volume`,
  readOnly: `${FIELD}.column.readOnly`,
  addVolume: `${SCREEN}.add_volume`,
  volumesUnlisted: `${SCREEN}.volumes_unlisted`,
  files: `${FIELD}.files`,
  filesHint: `${FIELD}.file.hint.content`,
  fileSecretChoice: `${FIELD}.file.caption.secret`,
  fileName: `${SCREEN}.label.file_name`,
  fileTarget: `${SCREEN}.label.file_target`,
  fileContent: `${SCREEN}.label.file_content`,
  fileSecret: `${SCREEN}.label.file_secret`,
  removeFile: `${SCREEN}.label.remove_file`,
  addFile: `${SCREEN}.add_file`,
  memory: `${SCREEN}.memory`,
  mib: `${SCREEN}.mib`,
  memoryHint: `${FIELD}.hint.memory`,
  cpu: `${SCREEN}.cpu`,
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
  unpasted: `${SCREEN}.error.paste`,
  cancel: `${SCREEN}.cancel`,
  leaveTitle: `${SCREEN}.leave.title`,
  leaveText: `${SCREEN}.leave.text`,
  leaveConfirm: `${SCREEN}.leave.confirm`,
  leaveStay: `${SCREEN}.leave.stay`,
} as const;

export type Restart = 'always' | 'on-failure' | 'no';

export type PairList = 'variables' | 'secrets';

export type RowList = PairList | 'volumes' | 'files';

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

export interface NewFile {
  name: string;
  target: string;
  secret: boolean;
  content: string;
}

export interface ServerDefaults {
  server: string | null;
  severalServers: boolean;
}

export interface NewContainer {
  server?: string;
  image: string;
  name: string;
  network?: string;
  port?: number;
  serverPort?: number;
  variables: Pair[];
  secrets: Pair[];
  volumes: Mount[];
  files: NewFile[];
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

const ROW_PATH = /^(variables|secrets|volumes|files)(?:\[(\d+)\](?:\.(\w+))?)?$/;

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

export type Pasted = { pairs: Pair[] } | { line: number };

function skipped(line: string): boolean {
  const trimmed = line.trim();
  return trimmed === '' || trimmed.startsWith('#');
}

function closingOf(text: string, quote: string): number | null {
  for (let at = text.indexOf(quote); at >= 0; at = text.indexOf(quote, at + 1)) {
    if (/^(?:\s*|\s+#.*)$/.test(text.slice(at + 1))) {
      return at;
    }
  }
  return null;
}

export function pastedPairs(text: string): Pasted | null {
  if (!/[=\r\n]/.test(text)) {
    return null;
  }
  const lines = text.split(/\r\n|\r|\n/);
  const meaningful = lines.filter((line) => !skipped(line));
  if (meaningful.length === 1 && VARIABLE_NAME.test(meaningful[0].trim())) {
    return null;
  }
  const pairs: Pair[] = [];
  for (let at = 0; at < lines.length; at++) {
    if (skipped(lines[at])) {
      continue;
    }
    const opened = at + 1;
    const line = lines[at].trim().replace(/^export\s+/, '');
    const equals = line.indexOf('=');
    const name = line.slice(0, equals).trim();
    if (equals < 0 || !VARIABLE_NAME.test(name)) {
      return { line: opened };
    }
    let value = lines[at].slice(lines[at].indexOf('=') + 1).trimStart();
    const quote = value[0];
    if (quote === '"' || quote === "'") {
      const parts: string[] = [];
      value = value.slice(1);
      let closing = closingOf(value, quote);
      while (closing === null) {
        parts.push(value);
        at++;
        if (at === lines.length) {
          return { line: opened };
        }
        value = lines[at];
        closing = closingOf(value, quote);
      }
      parts.push(value.slice(0, closing));
      value = parts.join('\n');
    } else {
      value = value.trimEnd();
      if (/^=+$/.test(value)) {
        return { line: opened };
      }
    }
    pairs.push({ name, value });
  }
  return { pairs };
}

export function bytesOf(text: string): number {
  return new Blob([text]).size;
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
