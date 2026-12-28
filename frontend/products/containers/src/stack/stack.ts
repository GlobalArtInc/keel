import type { CallError, TaskRef } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';
import { PUBLICATION_MASKS, amount, bytes } from '../container/container';

export const STACK_GET = 'containers.stack.get';
export const STACK_SAVE = 'containers.stack.save';
export const STACK_CHECK = 'containers.stack.check';
export const STACK_PLAN = 'containers.stack.plan';
export const STACK_APPLY = 'containers.stack.apply';
export const STACK_START = 'containers.stack.start';
export const STACK_STOP = 'containers.stack.stop';
export const STACK_RESTART = 'containers.stack.restart';
export const STACK_REMOVE = 'containers.stack.remove';
export const STACK_REMOVE_PREVIEW = 'containers.stack.remove.preview';
export const STACK_DELETE = 'containers.stack.delete';
export const STACK_LIST = 'containers.stack.list';
export const SERVER_OPTIONS = 'containers.server.options';

export const CHECK_DELAY_MS = 800;
export const SERVERS_PAGE = 100;

export const STACK_MASKS: readonly string[] = [
  'containers.stack.*',
  'containers.container.*',
  ...PUBLICATION_MASKS,
];

export const PLAN_CHANGED = 'containers.stack.error.plan_changed';
export const NOTHING_TO_DO = 'containers.stack.error.nothing_to_do';

const SCREEN = 'containers.stack.screen';

export const KEYS = {
  newTitle: `${SCREEN}.new_title`,
  title: `${SCREEN}.title`,
  pageTitle: `${SCREEN}.page_title`,
  tabFile: `${SCREEN}.tab.file`,
  tabContainers: `${SCREEN}.tab.containers`,
  kindOne: `${SCREEN}.kind_one`,
  kindMany: `${SCREEN}.kind_many`,
  working: `${SCREEN}.working`,
  workingText: `${SCREEN}.working_text`,
  progress: `${SCREEN}.progress`,
  apply: `${SCREEN}.apply.button`,
  applyOne: `${SCREEN}.apply.one`,
  applyMany: `${SCREEN}.apply.many`,
  applyTitle: `${SCREEN}.apply.title`,
  applyText: `${SCREEN}.apply.text`,
  applyMoved: `${SCREEN}.apply.moved`,
  applyOpens: `${SCREEN}.apply.opens`,
  applyNothing: `${SCREEN}.apply.nothing`,
  save: `${SCREEN}.save`,
  saved: `${SCREEN}.saved`,
  discard: `${SCREEN}.discard.button`,
  discardTitle: `${SCREEN}.discard.title`,
  discardText: `${SCREEN}.discard.text`,
  restart: `${SCREEN}.restart.button`,
  restartTitle: `${SCREEN}.restart.title`,
  restartText: `${SCREEN}.restart.text`,
  stop: `${SCREEN}.stop.button`,
  stopTitle: `${SCREEN}.stop.title`,
  stopText: `${SCREEN}.stop.text`,
  start: `${SCREEN}.start.button`,
  startTitle: `${SCREEN}.start.title`,
  startText: `${SCREEN}.start.text`,
  delete: `${SCREEN}.delete.button`,
  deleteTitle: `${SCREEN}.delete.title`,
  deleteText: `${SCREEN}.delete.text`,
  remove: `${SCREEN}.remove.button`,
  removeTitle: `${SCREEN}.remove.title`,
  removeText: `${SCREEN}.remove.text`,
  removeContainers: `${SCREEN}.remove.containers`,
  removeVolumes: `${SCREEN}.remove.volumes`,
  removeStored: `${SCREEN}.remove.stored`,
  removeType: `${SCREEN}.remove.type`,
  cancel: `${SCREEN}.cancel`,
  leaveTitle: `${SCREEN}.leave.title`,
  leaveText: `${SCREEN}.leave.text`,
  leaveConfirm: `${SCREEN}.leave.confirm`,
  leaveStay: `${SCREEN}.leave.stay`,
  server: `${SCREEN}.server.label`,
  serverPick: `${SCREEN}.server.pick`,
  serverFixed: `${SCREEN}.server.fixed`,
  name: `${SCREEN}.name`,
  fileTitle: `${SCREEN}.file.title`,
  fileNew: `${SCREEN}.file.new_hint`,
  whole: `${SCREEN}.file.whole`,
  changes: `${SCREEN}.file.changes`,
  modeLabel: `${SCREEN}.file.mode`,
  checking: `${SCREEN}.check.checking`,
  checked: `${SCREEN}.check.clean`,
  untouched: `${SCREEN}.check.untouched`,
  onSave: `${SCREEN}.check.on_save`,
  unchecked: `${SCREEN}.check.failed`,
  note: `${SCREEN}.check.note`,
  refusalLine: `${SCREEN}.refusal.line`,
  refusalFile: `${SCREEN}.refusal.file`,
  goToLine: `${SCREEN}.refusal.go`,
  changesTitle: `${SCREEN}.changes.title`,
  changesRefused: `${SCREEN}.changes.refused`,
  changesBlocked: `${SCREEN}.changes.blocked`,
  changesPending: `${SCREEN}.changes.pending`,
  changesUnknown: `${SCREEN}.changes.unknown`,
  changesNone: `${SCREEN}.changes.none`,
  changesFallback: `${SCREEN}.changes.fallback`,
  addressesTitle: `${SCREEN}.addresses.title`,
  addressesService: `${SCREEN}.addresses.service`,
  serverOnly: 'containers.container.view.address.server',
  membersTitle: `${SCREEN}.members.title`,
  membersEmpty: `${SCREEN}.members.empty`,
  memberName: `${SCREEN}.members.name`,
  memberState: `${SCREEN}.members.state`,
  memberCpu: `${SCREEN}.members.cpu`,
  memberCpuValue: `${SCREEN}.members.cpu_value`,
  memberMemory: `${SCREEN}.members.memory`,
  inputsTitle: `${SCREEN}.inputs.title`,
  variable: `${SCREEN}.inputs.variable`,
  value: `${SCREEN}.inputs.value`,
  file: `${SCREEN}.inputs.file`,
  usedBy: `${SCREEN}.inputs.used_by`,
  readOnly: `${SCREEN}.inputs.read_only`,
  hidden: `${SCREEN}.inputs.hidden`,
  missing: `${SCREEN}.inputs.not_given`,
  inputsHint: `${SCREEN}.inputs.hint`,
  editVariables: `${SCREEN}.inputs.edit_variables`,
  done: `${SCREEN}.inputs.done`,
  addVariable: `${SCREEN}.inputs.add_variable`,
  addFile: `${SCREEN}.inputs.add_file`,
  addNamed: `${SCREEN}.inputs.add_named`,
  secret: `${SCREEN}.inputs.secret`,
  content: `${SCREEN}.inputs.content`,
  keep: `${SCREEN}.inputs.keep`,
  removeVariable: `${SCREEN}.inputs.remove_variable`,
  removeFile: `${SCREEN}.inputs.remove_file`,
  reveal: 'containers.stack.error.reveal',
} as const;

export type StackState =
  'draft' | 'working' | 'running' | 'partial' | 'stopped' | 'error' | 'unknown';

export interface Message {
  key: string;
  params: Record<string, string | number>;
}

export interface StackVariable {
  name: string;
  value: string | null;
  secret: boolean;
  set: boolean;
}

export interface StackFile {
  name: string;
  content: string | null;
  size: number;
  secret: boolean;
  set: boolean;
}

export interface StackMember {
  id: string;
  name: string;
  service: string | null;
  status: string;
  health: string | null;
  cpu: number | null;
  memoryUsed: number | null;
}

export interface StackDetail {
  id: string;
  server: string;
  serverName: string;
  name: string;
  state: StackState;
  error: string | null;
  revision: number;
  applied: boolean;
  file: string;
  appliedFile: string | null;
  variables: StackVariable[];
  files: StackFile[];
  containers: StackMember[];
  volumes: string[];
  operation: { task: string; function: string } | null;
  canStart: boolean;
  canStop: boolean;
  canRestart: boolean;
  canRemove: boolean;
  canDelete: boolean;
}

export interface Refusal {
  file: string | null;
  line: number;
  column: number;
  key: string;
  params: Record<string, string>;
}

export interface ServiceMount {
  kind: 'volume' | 'file' | 'configs' | 'secrets' | 'folder' | 'server_folder';
  source: string;
  target: string;
  readOnly: boolean;
}

export interface Service {
  name: string;
  container: string;
  image: string;
  ports: { address: string | null; published: number | null; target: number; protocol: string }[];
  volumes: ServiceMount[];
}

export interface ChangeReason {
  field: string;
  name: string | null;
  was: string | null;
  now: string | null;
  hidden: boolean;
  line: number | null;
}

export interface Change {
  thing: 'container' | 'volume' | 'network';
  action: 'create' | 'recreate' | 'start' | 'keep' | 'remove' | 'unneeded';
  name: string;
  service: string | null;
  why: 'apart' | 'again' | null;
  reasons: ChangeReason[];
}

export interface StackWebsite {
  service: string;
  domain: string;
  from: number;
  to: number;
  fromAddress?: string;
  toAddress?: string;
}

export interface StackOpen {
  service: string;
  container: string;
  address: string;
  port: number;
  target: number;
  protocol: string;
}

export interface Checked {
  applicable: boolean;
  refusals: Refusal[];
  blocked: Message[];
  services: Service[];
  missingVariables: string[];
  missingFiles: string[];
  notes: { key: string; line: number; column: number }[];
  folders: { name: string; uid: number; gid: number }[];
  changes: Change[] | null;
  websites: StackWebsite[];
  opens: StackOpen[];
  changesUnknown: boolean;
  unrecorded: boolean;
}

export interface StackSaved {
  id: string;
  revision: number;
  checked: Checked;
}

export interface StackPlan {
  revision: number;
  plan: string | null;
  checked: Checked;
}

export interface Accepted extends TaskRef {
  operation: string;
  name: string;
  server: string;
}

export interface DraftVariable {
  name: string;
  value: string;
  secret: boolean;
}

export interface DraftFile {
  name: string;
  content: string;
  secret: boolean;
}

export interface Draft {
  server: string;
  name: string;
  file: string;
  variables: DraftVariable[];
  files: DraftFile[];
}

export interface Given {
  server: string;
  name: string;
  file: string;
  variables: { name: string; value?: string; secret: boolean }[];
  files: { name: string; content?: string; secret: boolean }[];
}

export interface Outgoing {
  given: Given;
  variables: number[];
  files: number[];
  unchecked: boolean;
}

export function givenOf(draft: Draft, saved: StackDetail | null, forCheck: boolean): Outgoing {
  const outgoing: Outgoing = {
    given: {
      server: draft.server,
      name: draft.name.trim(),
      file: draft.file,
      variables: [],
      files: [],
    },
    variables: [],
    files: [],
    unchecked: false,
  };
  draft.variables.forEach((row, index) => {
    const name = row.name.trim();
    if (name === '' && row.value === '') {
      return;
    }
    const stored = saved?.variables.find((held) => held.name === name);
    const given: Given['variables'][number] = { name, secret: row.secret };
    const revealing = !row.secret && stored?.secret === true && row.value === '';
    const kept = row.secret && row.value === '';
    const withheld = forCheck && row.secret && stored !== undefined;
    if (!revealing && !kept && !withheld) {
      given.value = row.value;
    }
    if (withheld && !kept && row.value !== (stored.value ?? '')) {
      outgoing.unchecked = true;
    }
    outgoing.given.variables.push(given);
    outgoing.variables.push(index);
  });
  draft.files.forEach((row, index) => {
    const name = row.name.trim();
    if (name === '' && row.content === '') {
      return;
    }
    const stored = saved?.files.find((held) => held.name === name);
    const given: Given['files'][number] = { name, secret: row.secret };
    const empty = row.content === '';
    const changed =
      stored === undefined
        ? !(row.secret && empty)
        : row.secret
          ? !empty && row.content !== (stored.content ?? '')
          : stored.secret
            ? !empty
            : row.content !== (stored.content ?? '');
    const withheld = forCheck && row.secret && stored !== undefined;
    if (changed && !withheld) {
      given.content = row.content;
    }
    if (changed && withheld) {
      outgoing.unchecked = true;
    }
    outgoing.given.files.push(given);
    outgoing.files.push(index);
  });
  return outgoing;
}

const SECRET_NAME = /PASSWORD|PASSWD|SECRET|TOKEN|CREDENTIAL|PRIVATE|(^|_)KEY(_|$)/i;

export function looksSecret(name: string): boolean {
  return SECRET_NAME.test(name);
}

export function draftOf(saved: StackDetail): Draft {
  return {
    server: saved.server,
    name: saved.name,
    file: saved.file,
    variables: saved.variables.map((row) => ({
      name: row.name,
      value: row.secret ? '' : (row.value ?? ''),
      secret: row.secret,
    })),
    files: saved.files.map((row) => ({
      name: row.name,
      content: row.secret ? '' : (row.content ?? ''),
      secret: row.secret,
    })),
  };
}

export function isDirty(draft: Draft, saved: StackDetail | null): boolean {
  if (saved === null) {
    return (
      draft.name !== '' || draft.file !== '' || draft.variables.length > 0 || draft.files.length > 0
    );
  }
  const held = draftOf(saved);
  return (
    draft.file !== held.file ||
    draft.name !== held.name ||
    draft.variables.length !== held.variables.length ||
    draft.files.length !== held.files.length ||
    draft.variables.some(
      (row) =>
        !held.variables.some(
          (other) =>
            other.name === row.name && other.value === row.value && other.secret === row.secret,
        ),
    ) ||
    draft.files.some(
      (row) =>
        !held.files.some(
          (other) =>
            other.name === row.name && other.content === row.content && other.secret === row.secret,
        ),
    )
  );
}

const COUNTED: readonly Change['action'][] = ['create', 'recreate', 'start', 'remove'];

export function countOf(checked: Checked | null): number {
  return (
    checked?.changes?.filter(
      (change) => change.thing === 'container' && COUNTED.includes(change.action),
    ).length ?? 0
  );
}

export function hasCode(error: CallError, key: string): boolean {
  return error.key === key || (error.fields?.some((field) => field.key === key) ?? false);
}

export interface Spot {
  list: 'variables' | 'files' | null;
  index: number;
  part: string;
}

const SPOT = /^(variables|files)\[(\d+)\](?:\.(\w+))?$/;

export function spotOf(path: string): Spot {
  const found = SPOT.exec(path);
  if (found === null) {
    return { list: null, index: -1, part: path };
  }
  const [, list, index, part] = found;
  return { list: list as 'variables' | 'files', index: Number(index), part: part ?? 'name' };
}

export type ChangeTone = 'warning';

export interface ChangeItem {
  icon: PhxIconName;
  tone?: ChangeTone;
  title: string;
  text: string | null;
}

type Translate = (key: string, params?: Record<string, unknown>) => string;

const ITEM = `${SCREEN}.item`;
const FIELDS: readonly string[] = ['image', 'mem_limit', 'environment', 'file_content'];
const SIZES: readonly string[] = ['mem_limit', 'shm_size'];
const WHOLE = /^\d+$/;

function shown(field: string, value: string, locale: string): string {
  if (!WHOLE.test(value)) {
    return value;
  }
  if (SIZES.includes(field)) {
    return bytes(Number(value), locale);
  }
  return field === 'cpus' ? amount(Number(value) / 1000, locale) : value;
}

function reasonOf(reason: ChangeReason, t: Translate, locale: string): string {
  const label = FIELDS.includes(reason.field) ? t(`${ITEM}.field.${reason.field}`) : reason.field;
  const subject = reason.name ? `${label} ${reason.name}` : label;
  if (reason.hidden) {
    return subject;
  }
  const was = reason.was === null ? t(`${ITEM}.absent`) : shown(reason.field, reason.was, locale);
  const now = reason.now === null ? t(`${ITEM}.absent`) : shown(reason.field, reason.now, locale);
  return `${subject} ${was} → ${now}`;
}

function itemOf(change: Change, t: Translate, locale: string): ChangeItem {
  if (change.action === 'unneeded') {
    return {
      icon: 'info',
      title: t(`${ITEM}.${change.thing}.unneeded`, { name: change.name }),
      text: t(`${ITEM}.unneeded`),
    };
  }
  const why = change.why === null ? [] : [t(`${ITEM}.why.${change.why}`)];
  const text = [...change.reasons.map((reason) => reasonOf(reason, t, locale)), ...why];
  return {
    icon:
      change.action === 'create' ? 'plus' : change.action === 'remove' ? 'trash-2' : 'rotate-cw',
    title: t(`${ITEM}.${change.thing}.${change.action}`, { name: change.name }),
    text: text.length === 0 ? null : text.join('. '),
  };
}

function websiteItemOf(website: StackWebsite, t: Translate): ChangeItem {
  const { service, domain, to, fromAddress, toAddress } = website;
  return {
    icon: 'globe',
    title: t(`${ITEM}.website.follows`, { domain, service }),
    text:
      fromAddress && toAddress
        ? t(`${ITEM}.website.moved`, { from: fromAddress, to: toAddress })
        : t(`${ITEM}.website.text`, { to }),
  };
}

export function openAddress({ address, port, protocol }: StackOpen): string {
  const host = address.includes(':') ? `[${address}]` : address;
  return `${host}:${port}${protocol === 'udp' ? '/udp' : ''}`;
}

function openItemOf(open: StackOpen, t: Translate): ChangeItem {
  return {
    icon: 'triangle-alert',
    tone: 'warning',
    title: t(`${ITEM}.open.title`, { service: open.service, address: openAddress(open) }),
    text: t(`${ITEM}.open.text`),
  };
}

export function changeItems(checked: Checked, t: Translate, locale: string): ChangeItem[] {
  const changes = checked.changes ?? [];
  const items: ChangeItem[] = [];
  const names = (thing: Change['thing'], action: Change['action']) =>
    changes
      .filter((change) => change.thing === thing && change.action === action)
      .map((change) => change.name)
      .join(', ');
  const acted = changes.filter((change) => change.action !== 'keep');
  items.push(
    ...acted
      .filter((change) => change.thing === 'container')
      .map((change) => itemOf(change, t, locale)),
    ...checked.opens.map((open) => openItemOf(open, t)),
    ...checked.websites.map((website) => websiteItemOf(website, t)),
    ...acted
      .filter((change) => change.thing !== 'container')
      .map((change) => itemOf(change, t, locale)),
  );
  const running = names('container', 'keep');
  if (running !== '') {
    items.push({
      icon: 'check',
      title: t(`${ITEM}.keep`, { names: running }),
      text: t(`${ITEM}.keep_text`),
    });
  }
  const volumes = names('volume', 'keep');
  if (volumes !== '') {
    items.push({ icon: 'check', title: t(`${ITEM}.volumes_stay`), text: volumes });
  }
  for (const folder of checked.folders) {
    items.push({
      icon: 'folder',
      title: t(`${ITEM}.folder`, { name: folder.name, uid: folder.uid }),
      text: t(`${ITEM}.folder_text`, { uid: folder.uid, gid: folder.gid }),
    });
  }
  return items;
}
