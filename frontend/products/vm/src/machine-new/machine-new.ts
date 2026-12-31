import type { KeelClient } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError, Choice, Choices, Envelope, FieldError } from '@globalart/keel/meta';
import type { PhxSelectOption } from '@globalart/phoenix-ui';
import { EMPTY, type Observable, catchError, expand, map, of, reduce } from 'rxjs';

export const MACHINE_CREATE = 'vm.machine.create';
export const MACHINE_FORM = 'vm.machine.form';
export const MACHINE_GET = 'vm.machine.get';
export const IMAGE_OPTIONS = 'vm.machine.image.options';
export const IMAGE_LIST = 'vm.image.list';
export const ACCOUNT_OPTIONS = 'keel.account.options';
export const NODE_GET = 'vm.node.get';
export const NETWORK_GET = 'vm.network.get';

export const PAGE = 100;

const MIB_PER_GIB = 1024;

export interface MachineDraft {
  account: string | null;
  image: string | null;
  name: string;
  vcpu: number | null;
  memoryGib: number | null;
  diskGib: number | null;
  network: string | null;
  address4: string | null;
  address6: string | null;
  keys: string;
  password: boolean;
  sshPassword: boolean | null;
  userData: string;
  start: boolean;
  node: string | null;
  storage: string | null;
}

export type MachineField = keyof MachineDraft;

export interface MachineScope {
  account: boolean;
  placement: boolean;
}

export interface LimitLeft {
  max: number;
  free: number;
}

export interface FormPool {
  id: string;
  subnet: string;
  next?: string | null;
  reserved: string[];
}

export interface FormImage {
  id: string;
  minDiskMib: number;
  login: string;
}

export interface FormRoom {
  id: string;
  freeMib: number;
}

export interface FormNode {
  id: string;
  name: string;
  reason?: string | null;
  freeMemoryMib?: number | null;
  storages?: FormRoom[];
}

export interface FormPlace {
  node: string;
  storage: string;
}

export interface FormAnswer {
  values?: Record<string, unknown>;
  options: Record<string, Choice[]>;
  limits: Record<string, LimitLeft | undefined>;
  pools: FormPool[];
  image?: FormImage | null;
  nodes?: FormNode[] | null;
  place?: FormPlace | null;
}

export interface Address {
  pool: string;
  ip: string | null;
}

export interface ImageRow {
  id: string;
  family: string;
  version?: string | null;
}

export interface ImageRows {
  data: ImageRow[];
  total: number;
}

export interface ImageCard {
  value: string;
  title: string;
  subtitle: string;
  letter: string;
  color: string;
}

export interface Translator {
  t(key: string, params?: Record<string, unknown>): string;
}

export interface Placed {
  fields: Partial<Record<MachineField, FieldError>>;
  unplaced: FieldError[];
}

export class Refused extends Error {
  constructor(readonly error: CallError) {
    super(error.key);
  }
}

const FAMILY_COLORS: Record<string, string> = {
  almalinux: '#2f6fb3',
  alpine: '#2b5d86',
  debian: '#b8325a',
  rocky: '#1f8f6a',
  ubuntu: '#d1592c',
};

const OTHER_COLOR = '#5b6478';

const PATHS: Record<string, MachineField> = {
  account: 'account',
  source: 'image',
  name: 'name',
  vcpu: 'vcpu',
  memoryMib: 'memoryGib',
  diskMib: 'diskGib',
  network: 'network',
  pool4: 'address4',
  ip4: 'address4',
  pool6: 'address6',
  ip6: 'address6',
  keys: 'keys',
  password: 'password',
  sshPassword: 'sshPassword',
  userData: 'userData',
  node: 'node',
  storage: 'storage',
};

const LIMITED: Record<string, MachineField> = {
  'vm.vcpu': 'vcpu',
  'vm.memory': 'memoryGib',
  'vm.disk': 'diskGib',
  'vm.ipv4': 'address4',
};

const BY_LIMIT = ['vm.machine.error.limit.', 'vm.disk.error.trash'];

export function gibOf(mib: number): number {
  return mib / MIB_PER_GIB;
}

export function mibOf(gib: number): number {
  return Math.round(gib * MIB_PER_GIB);
}

export function tenthDown(value: number): number {
  return Math.floor(value * 10) / 10;
}

export function tenthUp(value: number): number {
  return Math.ceil(value * 10) / 10;
}

export const NO_ADDRESS = 'none';

export function encodeAddress(pool: string | null, ip: string | null): string | null {
  if (pool === null) {
    return null;
  }
  return ip === null ? `pool:${pool}` : `ip:${pool}:${ip}`;
}

export function decodeAddress(value: string | null): Address | null {
  if (value === null || value === NO_ADDRESS) {
    return null;
  }
  const [kind, pool, ...rest] = value.split(':');
  return { pool, ip: kind === 'ip' ? rest.join(':') : null };
}

function addressWire(draft: MachineDraft): Record<string, string | null> {
  const four = decodeAddress(draft.address4);
  const six = decodeAddress(draft.address6);
  return {
    pool4: four?.pool ?? null,
    ip4: four?.ip ?? null,
    pool6: six?.pool ?? null,
    ip6: six?.ip ?? null,
  };
}

function sizeWire(draft: MachineDraft): Record<string, number> {
  const sizes: Record<string, number> = {};
  if (draft.vcpu !== null) {
    sizes['vcpu'] = draft.vcpu;
  }
  if (draft.memoryGib !== null) {
    sizes['memoryMib'] = mibOf(draft.memoryGib);
  }
  if (draft.diskGib !== null) {
    sizes['diskMib'] = mibOf(draft.diskGib);
  }
  return sizes;
}

function scopedWire(draft: MachineDraft, scope: MachineScope): Record<string, unknown> {
  const body: Record<string, unknown> = {};
  if (scope.account && draft.account !== null) {
    body['account'] = draft.account;
  }
  if (draft.image !== null) {
    body['source'] = { kind: 'image', image: draft.image };
  }
  if (draft.network !== null) {
    body['network'] = draft.network;
  }
  if (scope.placement && draft.node !== null) {
    body['node'] = draft.node;
  }
  if (scope.placement && draft.storage !== null) {
    body['storage'] = draft.storage;
  }
  return body;
}

export function formValues(draft: MachineDraft, scope: MachineScope): Record<string, unknown> {
  return { ...scopedWire(draft, scope), ...sizeWire(draft), ...addressWire(draft) };
}

export function createBody(draft: MachineDraft, scope: MachineScope): Record<string, unknown> {
  return {
    ...formValues(draft, scope),
    name: draft.name.trim(),
    keys: draft.keys.trim() === '' ? null : draft.keys,
    password: draft.password,
    sshPassword: draft.password ? draft.sshPassword : null,
    userData: draft.userData.trim() === '' ? null : draft.userData,
    start: draft.start,
  };
}

function answeredId(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

export function patchOf(
  values: Record<string, unknown>,
  sent: MachineDraft,
  held: MachineDraft,
): Partial<MachineDraft> {
  const patch: Partial<MachineDraft> = {};
  for (const name of ['network', 'node', 'storage'] as const) {
    if (name in values && held[name] === sent[name]) {
      patch[name] = answeredId(values[name]);
    }
  }
  for (const [address, pool, ip] of [
    ['address4', 'pool4', 'ip4'],
    ['address6', 'pool6', 'ip6'],
  ] as const) {
    if ((pool in values || ip in values) && held[address] === sent[address]) {
      const before = decodeAddress(sent[address]);
      patch[address] = encodeAddress(
        pool in values ? answeredId(values[pool]) : (before?.pool ?? null),
        ip in values ? answeredId(values[ip]) : (before?.ip ?? null),
      );
    }
  }
  return patch;
}

export function poolsOf(pools: readonly FormPool[], version: 4 | 6): FormPool[] {
  return pools.filter((pool) => pool.subnet.includes(':') === (version === 6));
}

function firstFree(words: Translator, pool: FormPool, version: 4 | 6): string | null {
  if (version === 4 && pool.next) {
    return words.t('vm.machine.text.next_address', { ip: pool.next });
  }
  if (version === 6 && (pool.next || pool.reserved.length === 0)) {
    return words.t('vm.machine.new.firstFree');
  }
  return null;
}

export function addressOptions(
  words: Translator,
  pools: readonly FormPool[],
  version: 4 | 6,
): PhxSelectOption<string>[] {
  const family = poolsOf(pools, version);
  const offered = family.flatMap((pool) => {
    const hint = family.length > 1 ? pool.subnet : undefined;
    const options: PhxSelectOption<string>[] = [];
    const first = firstFree(words, pool, version);
    if (first !== null) {
      options.push({ value: `pool:${pool.id}`, label: first, hint });
    } else if (pool.reserved.length === 0) {
      const label = words.t('vm.machine.text.no_address_left');
      options.push({ value: `pool:${pool.id}`, label, hint, disabled: true });
    }
    for (const ip of pool.reserved) {
      options.push({ value: `ip:${pool.id}:${ip}`, label: ip, hint });
    }
    return options;
  });
  if (offered.length === 0) {
    return offered;
  }
  return [...offered, { value: NO_ADDRESS, label: words.t('vm.machine.new.noAddress') }];
}

export function imageCards(
  words: Translator,
  choices: readonly Choice[],
  rows: readonly ImageRow[],
): ImageCard[] {
  const known = new Map(rows.map((row) => [row.id, row]));
  const seen = new Map<string, number>();
  for (const choice of choices) {
    const row = known.get(choice.value);
    const pair = `${row?.family} ${row?.version}`;
    seen.set(pair, (seen.get(pair) ?? 0) + 1);
  }
  return choices.map((choice) => {
    const row = known.get(choice.value);
    const family = row === undefined || row.family === 'other' ? null : row.family;
    const title = family === null ? choice.label : words.t(`vm.image.family.${family}`);
    const alone = seen.get(`${row?.family} ${row?.version}`) === 1;
    const subtitle = family === null ? '' : alone && row?.version ? row.version : choice.label;
    return {
      value: choice.value,
      title,
      subtitle,
      letter: [...title][0]?.toUpperCase() ?? '',
      color: FAMILY_COLORS[family ?? ''] ?? OTHER_COLOR,
    };
  });
}

function filled(entry: FieldError, error: CallError): FieldError {
  if (entry.code || entry.key) {
    return entry;
  }
  return { ...entry, code: error.code, key: error.key, params: entry.params ?? error.params };
}

function fieldFor(finding: FieldError): MachineField | null {
  const root = /^[^.[]*/.exec(finding.path)?.[0] ?? '';
  if (root !== '') {
    return PATHS[root] ?? null;
  }
  const limit = finding.params?.['limit'];
  if (typeof limit === 'string' && BY_LIMIT.some((prefix) => finding.key?.startsWith(prefix))) {
    return LIMITED[limit] ?? null;
  }
  return null;
}

export function placeErrors(error: CallError): Placed {
  const entries = error.fields?.length ? error.fields : [{ path: '' }];
  const placed: Placed = { fields: {}, unplaced: [] };
  for (const finding of entries.map((entry) => filled(entry, error))) {
    const field = fieldFor(finding);
    if (field === null) {
      placed.unplaced.push(finding);
    } else {
      placed.fields[field] ??= finding;
    }
  }
  return placed;
}

export function answered<T>(client: KeelClient, func: string, body: unknown): Observable<T> {
  return client.call<T>(func, body).pipe(
    catchError((error: unknown) => of<Envelope<T>>({ ok: false, error: unreachable(error) })),
    map((envelope) => {
      if (!envelope.ok) {
        throw new Refused(envelope.error);
      }
      return envelope.data;
    }),
  );
}

export function allChoices(
  client: KeelClient,
  func: string,
  scope: Record<string, unknown>,
): Observable<Choice[]> {
  const page = (cursor?: string) => answered<Choices>(client, func, { limit: PAGE, scope, cursor });
  return page().pipe(
    expand((answer) => (answer.more ? page(answer.data.at(-1)?.value) : EMPTY)),
    reduce((all, answer) => [...all, ...answer.data], [] as Choice[]),
  );
}

export function allImages(client: KeelClient): Observable<ImageRow[]> {
  const page = (number: number) =>
    answered<ImageRows>(client, IMAGE_LIST, { page: number, pageSize: PAGE });
  let number = 1;
  return page(number).pipe(
    expand((answer) => (answer.data.length === PAGE ? page(++number) : EMPTY)),
    reduce((all, answer) => [...all, ...answer.data], [] as ImageRow[]),
  );
}

export function callError(error: unknown): CallError {
  return error instanceof Refused ? error.error : unreachable(error);
}
