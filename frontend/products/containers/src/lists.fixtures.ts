const KIB = 1024;
const MIB = 1024 * KIB;
const GIB = 1024 * MIB;

export interface ContainerRow {
  id: string;
  name: string;
  status:
    'created' | 'running' | 'restarting' | 'paused' | 'stopped' | 'failed' | 'violates' | 'unknown';
  serverId: string;
  project: string | null;
  image: string;
  cpu: string | null;
  memoryUsed: number | null;
  address: string | null;
  updateTag: string | null;
  note: string | null;
  canStart: boolean;
  canStop: boolean;
  canRestart: boolean;
  canRemove: boolean;
  canUpdate: boolean;
  canRevert: boolean;
}

export interface StackRow {
  id: string;
  name: string;
  state: 'draft' | 'running' | 'partial' | 'stopped' | 'error';
  serverId: string;
  containers: number;
}

export interface ImageRow {
  id: string;
  repository: string;
  serverId: string;
  state: 'used' | 'unused' | 'ready' | 'kept';
  containers: string[] | null;
  size: number;
  updateTag: string | null;
  canRemove: boolean;
}

export interface VolumeRow {
  id: string;
  name: string;
  serverId: string;
  containers: string[] | null;
  size: number | null;
  canRemove: boolean;
}

export interface NetworkRow {
  id: string;
  name: string;
  serverId: string;
  driver: string;
  subnet: string | null;
  containers: string[] | null;
  canRemove: boolean;
}

export interface RegistryRow {
  id: string;
  name: string;
  host: string;
  login: string | null;
  loginHost: string | null;
  checkedAt: string | null;
  error: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface ServerRow {
  id: string;
  name: string;
  icon: string;
  state: 'new' | 'connected' | 'silent' | 'no_engine' | 'no_policy' | 'error';
  stateText: string | null;
  address: string;
  engine: string | null;
  containersTotal: number;
  cpu: string | null;
  memoryUsed: string | null;
  diskUsed: string | null;
  problem: string | null;
  canRestart: boolean;
}

function id(suffix: string): string {
  return `01J9C${'0'.repeat(21 - suffix.length)}${suffix}`;
}

const LOCAL = id('S1');
const APP = id('S2');
const MON = id('S3');
const OFFICE = id('S4');

export const SERVER_OPTIONS = {
  data: [
    { value: LOCAL, label: 'This server' },
    { value: APP, label: 'app-1' },
    { value: MON, label: 'mon-1' },
    { value: OFFICE, label: 'office' },
  ],
  more: false,
};

export const SILENT_NOTE = 'office has not answered since 14:52. What is shown may be out of date.';

export const NOT_CONFIGURED_NOTE =
  'Containers are not set up on This server. Run on it as root: keel containers setup';

const FOREIGN_NOTE = 'It was not created by Keel, so it cannot be updated from here';

function container(
  key: string,
  name: string,
  serverId: string,
  image: string,
  change: Partial<ContainerRow> = {},
): ContainerRow {
  return {
    id: id(key),
    name,
    status: 'running',
    serverId,
    project: null,
    image,
    cpu: '1 %',
    memoryUsed: 96 * MIB,
    address: null,
    updateTag: null,
    note: null,
    canStart: false,
    canStop: true,
    canRestart: true,
    canRemove: true,
    canUpdate: true,
    canRevert: false,
    ...change,
  };
}

const FOREIGN: Partial<ContainerRow> = {
  note: FOREIGN_NOTE,
  canRemove: false,
  canUpdate: false,
};

export const CONTAINERS: ContainerRow[] = [
  container('C1', 'adminer', LOCAL, 'adminer:5.4.1', {
    status: 'violates',
    cpu: '0 %',
    memoryUsed: 38 * MIB,
    address: '0.0.0.0:8081',
    note: 'The container breaks the policy of the server: it runs with all the rights of the server; the capability SYS_ADMIN is given',
    canRemove: false,
    canUpdate: false,
  }),
  container('C2', 'blog', OFFICE, 'wordpress:6.8', {
    status: 'unknown',
    cpu: null,
    memoryUsed: null,
    address: '10.20.0.14:8080',
    note: FOREIGN_NOTE,
    canStop: false,
    canRestart: false,
    canRemove: false,
    canUpdate: false,
  }),
  container('C3', 'gitea', LOCAL, 'gitea/gitea:1.25.2', {
    ...FOREIGN,
    cpu: '2 %',
    memoryUsed: 204 * MIB,
    address: '0.0.0.0:2222, 127.0.0.1:3000',
  }),
  container('C4', 'grafana', MON, 'grafana/grafana:12.3.0', {
    status: 'restarting',
    project: 'monitoring',
    cpu: null,
    memoryUsed: null,
    address: '10.20.0.22:3000',
    updateTag: '12.3.1',
    note: 'The container stops by itself again and again, the last time with the code 1',
    canRevert: true,
  }),
  container('C5', 'prometheus', MON, 'prom/prometheus:v3.8.0', {
    project: 'monitoring',
    cpu: '7 %',
    memoryUsed: 842 * MIB,
    address: '127.0.0.1:9090',
  }),
  container('C6', 'shop-api', APP, 'registry.example.com/shop/api:2.14.0', {
    project: 'shop',
    cpu: '18 %',
    memoryUsed: 412 * MIB,
    address: '10.20.0.21:8000',
    canRevert: true,
  }),
  container('C7', 'shop-db', APP, 'postgres:17.6', {
    project: 'shop',
    cpu: '9 %',
    memoryUsed: 1180 * MIB,
    updateTag: '17.7',
  }),
  container('C8', 'shop-web', APP, 'nginx:1.29.2', {
    project: 'shop',
    cpu: '2 %',
    memoryUsed: 48 * MIB,
    address: '0.0.0.0:80, 0.0.0.0:443',
    updateTag: '1.29.4',
  }),
  container('C9', 'wiki-app', LOCAL, 'requarks/wiki:2.5', {
    status: 'stopped',
    project: 'wiki',
    cpu: null,
    memoryUsed: null,
    canStart: true,
    canStop: false,
    canRestart: false,
  }),
  container('C10', 'wiki-db', LOCAL, 'postgres:17.7', {
    project: 'wiki',
    memoryUsed: 164 * MIB,
  }),
];

export const CONTAINER_TOTALS = {
  memoryUsed: CONTAINERS.reduce((total, row) => total + (row.memoryUsed ?? 0), 0),
};

function stack(
  key: string,
  name: string,
  state: StackRow['state'],
  serverId: string,
  containers: number,
): StackRow {
  return { id: id(key), name, state, serverId, containers };
}

export const STACKS: StackRow[] = [
  stack('K1', 'backup', 'draft', LOCAL, 0),
  stack('K2', 'mail', 'error', APP, 0),
  stack('K3', 'monitoring', 'partial', MON, 2),
  stack('K4', 'shop', 'running', APP, 3),
  stack('K5', 'wiki', 'partial', LOCAL, 2),
];

function image(
  key: string,
  repository: string,
  serverId: string,
  size: number,
  containers: string[] | null,
  change: Partial<ImageRow> = {},
): ImageRow {
  return {
    id: id(key),
    repository,
    serverId,
    state: containers === null ? 'unused' : 'used',
    containers,
    size: size * MIB,
    updateTag: null,
    canRemove: containers === null,
    ...change,
  };
}

export const IMAGES: ImageRow[] = [
  image('I1', 'adminer:5.4.1', LOCAL, 118, ['adminer']),
  image('I2', 'gitea/gitea:1.25.2', LOCAL, 176, ['gitea']),
  image('I3', 'grafana/grafana:12.2.1', MON, 618, null),
  image('I4', 'grafana/grafana:12.3.0', MON, 632, ['grafana'], { updateTag: '12.3.1' }),
  image('I5', 'nginx:1.29.2', APP, 72, ['shop-web'], { updateTag: '1.29.4' }),
  image('I6', 'postgres:17.6', APP, 438, ['shop-db'], { updateTag: '17.7' }),
  image('I7', 'postgres:17.7', APP, 438, ['shop-db'], { state: 'ready' }),
  image('I8', 'registry.example.com/shop/api:2.13.2', APP, 183, ['shop-api'], { state: 'kept' }),
  image('I9', 'registry.example.com/shop/api:2.14.0', APP, 184, ['shop-api']),
  image('I10', 'wordpress:6.8', OFFICE, 712, ['blog']),
  image('I11', 'Image without a name', APP, 391, null),
];

export const IMAGE_TOTALS = {
  size: IMAGES.reduce((total, row) => total + row.size, 0),
};

function volume(
  key: string,
  name: string,
  serverId: string,
  size: number | null,
  containers: string[] | null,
  canRemove = false,
): VolumeRow {
  return { id: id(key), name, serverId, containers, size, canRemove };
}

export const VOLUMES: VolumeRow[] = [
  volume('V1', 'blog_files', OFFICE, null, ['blog']),
  volume('V2', 'monitoring_prometheus', MON, 6 * GIB, ['prometheus']),
  volume('V3', 'shop_cache', APP, 24 * MIB, null, true),
  volume('V4', 'shop_database', APP, 18 * GIB, ['shop-db']),
  volume('V5', 'wiki_database', LOCAL, 740 * MIB, ['wiki-db']),
];

function network(
  key: string,
  name: string,
  serverId: string,
  subnet: string,
  containers: string[] | null,
  canRemove = false,
): NetworkRow {
  return { id: id(key), name, serverId, driver: 'bridge', subnet, containers, canRemove };
}

export const NETWORKS: NetworkRow[] = [
  network('N1', 'bridge', LOCAL, '10.88.0.0/24', ['adminer', 'gitea']),
  network('N2', 'monitoring_default', MON, '10.89.1.0/24', ['grafana', 'prometheus']),
  network('N3', 'shop_default', APP, '10.89.2.0/24', ['shop-api', 'shop-db', 'shop-web']),
  network('N4', 'staging', APP, '10.89.3.0/24', null, true),
  network('N5', 'wiki_default', LOCAL, '10.89.4.0/24', ['wiki-app', 'wiki-db']),
];

function registry(
  key: string,
  name: string,
  host: string,
  login: string | null,
  error: string | null = null,
): RegistryRow {
  return {
    id: id(key),
    name,
    host,
    login,
    loginHost: null,
    checkedAt: '2026-12-25T14:40:00Z',
    error,
    createdAt: '2026-12-01T10:00:00Z',
    updatedAt: '2026-12-25T14:40:00Z',
  };
}

export const REGISTRIES: RegistryRow[] = [
  registry('R1', 'Company', 'registry.example.com', 'deploy'),
  registry('R2', 'Mirror', 'mirror.example.com', null),
  registry(
    'R3',
    'Partner',
    'images.partner.example.com',
    'shop-pull',
    'containers.registry.error.login_refused',
  ),
];

function server(
  serverId: string,
  name: string,
  address: string,
  containersTotal: number,
  change: Partial<ServerRow> = {},
): ServerRow {
  return {
    id: serverId,
    name,
    icon: 'server',
    state: 'connected',
    stateText: null,
    address,
    engine: 'Docker 29.1.3',
    containersTotal,
    cpu: null,
    memoryUsed: null,
    diskUsed: null,
    problem: null,
    canRestart: true,
    ...change,
  };
}

export const SERVERS: ServerRow[] = [
  server(LOCAL, 'This server', '192.0.2.10', 4, {
    cpu: '14 %',
    memoryUsed: '6.1 of 16 GiB',
    diskUsed: '82 of 200 GiB',
  }),
  server(APP, 'app-1', '198.51.100.21', 3, {
    cpu: '34 %',
    memoryUsed: '9.4 of 32 GiB',
    diskUsed: '148 of 400 GiB',
  }),
  server(MON, 'mon-1', '198.51.100.22', 2, {
    engine: 'Podman 5.7.0',
    cpu: '11 %',
    memoryUsed: '2.3 of 8 GiB',
    diskUsed: '78 of 100 GiB',
  }),
  server(OFFICE, 'office', '203.0.113.40', 1, {
    state: 'silent',
    stateText: 'No answer since 14:52',
    engine: 'Docker 28.5.2',
    canRestart: false,
  }),
];

export const SERVER_TOTALS = {
  containersTotal: SERVERS.reduce((total, row) => total + row.containersTotal, 0),
};
