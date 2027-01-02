import type { Descriptor } from '@globalart/keel/meta';
import { PORT_LIST, type Firewall, type Port, type Trial } from './firewall/firewall';

export const PORTS_DESCRIPTOR: Descriptor = {
  keel: 1,
  name: PORT_LIST,
  module: 'guard',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin', permission: 'guard.firewall.read' },
  key: 'id',
  params: true,
  result: true,
  ui: {
    title: 'guard.firewall.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'ports', type: 'text', under: true },
      { key: 'program', type: 'text', under: true },
      { key: 'openTo', type: 'status', beside: true, text_from: 'openText' },
      { key: 'markText', type: 'text', under: true },
    ],
  },
};

export const SSH_PORT: Port = {
  id: 'ssh',
  service: 'ssh',
  name: 'SSH',
  ports: '22',
  program: 'sshd',
  openTo: 'addresses',
  openText: '2 addresses',
  addresses: ['192.0.2.10'],
  alwaysFrom: ['192.0.2.200'],
  own: { openTo: 'addresses', addresses: ['192.0.2.10'] },
  overlaps: [],
  mark: null,
  markText: null,
  note: 'office',
  revision: 'r'.repeat(64),
  isRule: true,
  isOffered: false,
  isAlwaysOpen: false,
  canEdit: true,
  canClose: true,
};

export const NODES_PORT: Port = {
  ...SSH_PORT,
  id: 'nodes',
  service: 'nodes',
  name: 'Connected servers',
  ports: '1501',
  program: 'keel',
  openTo: 'everyone',
  openText: 'Everyone',
  addresses: [],
  alwaysFrom: [],
  own: null,
  mark: 'nodes',
  markText: 'Keel keeps it open',
  note: '',
  isRule: false,
  isOffered: true,
  isAlwaysOpen: true,
  canClose: false,
};

export const WAITING: Trial = {
  id: 't1',
  left: 120,
  isEntered: false,
  sshSeen: [],
  changes: [],
};

export const OFF: Firewall = {
  state: 'off',
  isOn: false,
  isManageable: true,
  obstacle: null,
  conflicts: [],
  rules: null,
  trial: null,
  rolledBack: null,
  entry: { way: 'direct', address: '192.0.2.10', port: 1500, network: '192.0.2.10' },
  ssh: { isInstalled: true, ports: [22] },
  isFtpSilent: false,
  problems: [],
};

export const ON: Firewall = { ...OFF, state: 'on', isOn: true, rules: 1 };

export const ON_TRIAL: Firewall = { ...ON, state: 'trial', trial: WAITING };
