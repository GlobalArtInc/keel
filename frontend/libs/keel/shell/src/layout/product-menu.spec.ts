import type { BootMenuItem, BootSwitcher } from '@globalart/keel/meta';
import {
  destinationOf,
  firstKnown,
  parseMemory,
  pickValue,
  productEntries,
  rememberedNarrow,
  rememberedValue,
  settledValue,
  splitAtDividers,
  switcherLinks,
  withNarrow,
  withValue,
  type ChoiceList,
  type Scope,
} from './product-menu';
import { itemLeaves, leavesOf } from './sidebar';

function node(path: string, func: string, extra: Partial<BootMenuItem> = {}): BootMenuItem {
  return { path, func, label: `${func}.title`, ...extra };
}

const SECTION: BootMenuItem = node('kube/resources', 'kube.node.list', {
  own_menu: true,
  children: [
    node('kube/resources/nodes', 'kube.node.list', { scoped: true }),
    node('kube/resources/workloads', 'kube.pod.list', {
      children: [node('kube/resources/workloads/pods', 'kube.pod.list', { scoped: true })],
    }),
    node('kube/resources/flux', 'kube.flux.list', {
      children: [node('kube/resources/flux/sources', 'kube.flux.list', { scoped: true })],
    }),
    node('kube/resources/registries', 'kube.registry.list', { divided: true }),
  ],
});

const LIST: ChoiceList = {
  choices: [
    { value: 'c1', label: 'production' },
    { value: 'c2', label: 'staging' },
  ],
  complete: true,
  failure: null,
};

const EMPTY: ChoiceList = { choices: [], complete: true, failure: null };

const PARTIAL: ChoiceList = { ...LIST, complete: false };

const SCOPE: Scope = { param: 'cluster', value: 'c 1' };

const label = (key: string) => key;

function entries(absent: string[] = [], scope: Scope | null = SCOPE) {
  return productEntries(SECTION.children ?? [], label, absent, scope);
}

describe('the entries of a product menu', () => {
  it('leave out what the choice does not have, and a branch that is left empty', () => {
    const paths = (absent: string[]) =>
      entries(absent)
        .flatMap((entry) => leavesOf(entry))
        .map((entry) => entry.path);
    expect(paths(['kube/resources/flux'])).toEqual([
      'kube/resources/nodes',
      'kube/resources/workloads/pods',
      'kube/resources/registries',
    ]);
    expect(entries(['kube/resources/workloads/pods']).map((entry) => entry.path)).not.toContain(
      'kube/resources/workloads',
    );
    expect(itemLeaves(SECTION.children ?? [])).toHaveLength(4);
  });

  it('a scoped entry carries the value in its address and no other does', () => {
    const urls = entries()
      .flatMap((entry) => leavesOf(entry))
      .map((entry) => entry.url);
    expect(urls).toEqual([
      '/f/kube.node.list?cluster=c%201',
      '/f/kube.pod.list?cluster=c%201',
      '/f/kube.flux.list?cluster=c%201',
      '/f/kube.registry.list',
    ]);
  });

  it('a scoped entry is disabled without a value and free without a switcher', () => {
    const disabled = (scope: Scope | null) =>
      entries([], scope)
        .flatMap((entry) => leavesOf(entry))
        .map((entry) => entry.disabled);
    expect(disabled({ param: 'cluster', value: null })).toEqual([true, true, true, false]);
    expect(disabled(null)).toEqual([false, false, false, false]);
  });

  it('a divided entry starts a block of its own', () => {
    expect(splitAtDividers(entries()).map((block) => block.length)).toEqual([3, 1]);
  });

  it('the line of an entry that is hidden moves to the next one shown', () => {
    const items = [
      node('a/b/nodes', 'kube.node.list'),
      node('a/b/flux', 'kube.flux.list', { divided: true }),
      node('a/b/registries', 'kube.registry.list'),
    ];
    const shown = productEntries(items, label, ['a/b/flux'], null);
    expect(shown.map((entry) => [entry.path, entry.divided])).toEqual([
      ['a/b/nodes', false],
      ['a/b/registries', true],
    ]);
  });

  it('a new choice leads to the highlighted entry, else to the first scoped one', () => {
    expect(destinationOf(entries(), 'kube.pod.list')?.func).toBe('kube.pod.list');
    expect(destinationOf(entries(), 'kube.registry.list')?.func).toBe('kube.node.list');
    expect(destinationOf(entries(['kube/resources/workloads']), 'kube.pod.list')?.func).toBe(
      'kube.node.list',
    );
  });
});

describe('a branch that grows', () => {
  const branch = node('kube/resources/custom', 'kube.definition.list', {
    growth: { func: 'kube.custom.options', to: 'kube.custom.list', param: 'kind', narrowed: true },
    children: [node('kube/resources/custom/definitions', 'kube.definition.list', { scoped: true })],
  });
  const kinds: ChoiceList = {
    choices: [
      { value: 'certificates.cert-manager.io', label: 'Certificate', group: 'cert-manager.io' },
      { value: 'issuers.cert-manager.io', label: 'Issuer', group: 'cert-manager.io' },
      { value: 'scalers.keda.sh', label: 'Scaler', group: 'keda.sh' },
    ],
    complete: true,
    failure: null,
  };
  const grown = (value: string | null, list: ChoiceList | null) =>
    productEntries(
      [branch],
      label,
      [],
      { param: 'cluster', value, narrow: { param: 'namespaces', value: 'shop' } },
      { list: () => list, rows: [node('a/b/vpa', 'kube.vpa.list', { scoped: true })] },
    )[0];

  it('puts the groups and their kinds under the entries that do not change', () => {
    const entry = grown('c1', kinds);
    expect(entry.tabs.map((tab) => [tab.label, tab.tabs.map((kind) => kind.label)])).toEqual([
      ['kube.definition.list.title', []],
      ['cert-manager.io', ['Certificate', 'Issuer']],
      ['keda.sh', ['Scaler']],
    ]);
    const [certificate] = entry.tabs[1].tabs;
    expect(certificate.url).toBe(
      '/f/kube.custom.list?cluster=c1&kind=certificates.cert-manager.io&namespaces=shop',
    );
    expect(certificate.key).toBe('kube.custom.list|certificates.cert-manager.io');
    expect(entry.growing).toBe(false);
  });

  it('opens the list a choice names with the flags of its entry, and hides it without one', () => {
    const own: ChoiceList = {
      ...kinds,
      choices: [
        { value: 'vpas.autoscaling.k8s.io', label: 'VPA', group: 'auto', to: 'kube.vpa.list' },
        { value: 'routes.gateway.io', label: 'Route', group: 'gateway', to: 'kube.route.list' },
      ],
    };
    const [, ...groups] = grown('c1', own).tabs;
    expect(groups.map((group) => group.label)).toEqual(['auto']);
    expect(groups[0].tabs.map((row) => [row.key, row.url])).toEqual([
      [
        'kube.vpa.list|vpas.autoscaling.k8s.io',
        '/f/kube.vpa.list?cluster=c1&kind=vpas.autoscaling.k8s.io',
      ],
    ]);
  });

  it('is growing while unread, and does not grow without the value above it', () => {
    expect(grown('c1', null).growing).toBe(true);
    const bare = grown(null, kinds);
    expect([bare.growing, bare.tabs.length]).toEqual([false, 1]);
  });

  it('a new choice keeps the kind it has, else goes to the entry named for that', () => {
    const entry = [grown('c2', kinds)];
    const kept = destinationOf(entry, 'kube.custom.list|scalers.keda.sh', 'kube.definition.list');
    expect(kept?.key).toBe('kube.custom.list|scalers.keda.sh');
    const lost = destinationOf(entry, 'kube.custom.list|gone', 'kube.definition.list');
    expect(lost?.key).toBe('kube.definition.list');
  });
});

describe('the value of the switcher', () => {
  it('is the one of the address, else the remembered one, else the first choice', () => {
    expect(pickValue('c2', 'c1', LIST)).toBe('c2');
    expect(pickValue(null, 'c2', LIST)).toBe('c2');
    expect(pickValue(null, null, LIST)).toBe('c1');
    expect(pickValue(null, 'c2', null)).toBe('c2');
    expect(pickValue('c2', 'c1', EMPTY)).toBeNull();
  });

  it('remembers the address and drops what is no longer among all the choices', () => {
    expect(settledValue('c2', 'c1', LIST)).toBe('c2');
    expect(settledValue(null, 'gone', LIST)).toBeNull();
    expect(settledValue(null, 'gone', PARTIAL)).toBe('gone');
    expect(settledValue('gone', 'c1', LIST)).toBe('c1');
    expect(pickValue(null, 'gone', LIST)).toBe('c1');
  });

  it('remembers nothing from an address before the choices are read', () => {
    const failed: ChoiceList = {
      choices: [],
      complete: false,
      failure: { code: 'not_found', key: 'keel.error.function_not_found' },
    };
    expect(settledValue('gone', 'c1', null)).toBe('c1');
    expect(settledValue('gone', 'c1', failed)).toBe('c1');
  });

  it('takes the first of the held values that is still a choice', () => {
    expect(firstKnown([null, 'gone', 'c2', 'c1'], LIST)).toBe('c2');
    expect(firstKnown(['gone'], LIST)).toBeNull();
  });
});

describe('the links of the switcher', () => {
  const switcher: BootSwitcher = {
    label: 'kube.menu.cluster',
    func: 'kube.cluster.options',
    param: 'cluster',
    all: { func: 'kube.cluster.list', label: 'all' },
    edit: { func: 'kube.cluster.edit', label: 'edit' },
  };

  it('draws what the boot names and edits only the present choice', () => {
    const chosen = { value: 'c1', label: 'production' };
    expect(switcherLinks(switcher, chosen, label).map((link) => [link.kind, link.url])).toEqual([
      ['all', '/f/kube.cluster.list'],
      ['edit', '/f/kube.cluster.edit?id=c1'],
    ]);
    expect(switcherLinks(switcher, null, label).map((link) => link.kind)).toEqual(['all']);
  });
});

describe('what the menu remembers', () => {
  it('keeps the value of a section and reads anything else as nothing', () => {
    const memory = withValue({}, 'kube/resources', 'c1');
    const stored = parseMemory(JSON.stringify({ v: 1, sections: memory }));
    expect(rememberedValue(stored, 'kube/resources')).toBe('c1');
    expect(parseMemory('nonsense')).toEqual({});
    expect(parseMemory('{"v":1,"sections":{"a":{"value":2}}}')).toEqual({});
  });

  it('reads an older memory that still names branches, and writes it back without them', () => {
    const older = '{"v":1,"sections":{"k":{"value":"c1","branches":{"a":true}}}}';
    expect(parseMemory(older)).toEqual({ k: { value: 'c1' } });
  });
});

describe('the second choice of a menu', () => {
  const narrowed: BootMenuItem[] = [
    node('kube/resources/nodes', 'kube.node.list', { scoped: true }),
    node('kube/resources/pods', 'kube.pod.list', { scoped: true, narrowed: true }),
  ];
  const urls = (value: string | null, names: string) =>
    productEntries(narrowed, label, [], {
      param: 'cluster',
      value,
      narrow: { param: 'namespaces', value: names },
    }).map((entry) => entry.url);

  it('goes to the narrowed entries alone, and to none without a choice above it', () => {
    expect(urls('c1', 'data,shop')).toEqual([
      '/f/kube.node.list?cluster=c1',
      '/f/kube.pod.list?cluster=c1&namespaces=data,shop',
    ]);
    expect(urls('c1', '')).toEqual(['/f/kube.node.list?cluster=c1', '/f/kube.pod.list?cluster=c1']);
    expect(urls(null, 'data')).toEqual(['/f/kube.node.list', '/f/kube.pod.list']);
  });

  it('is remembered for each value above it, and what is not a name is not read back', () => {
    const memory = withNarrow(withNarrow({}, 'k', 'c1', 'shop'), 'k', 'c2', '*');
    expect(rememberedNarrow(memory, 'k', 'c1')).toBe('shop');
    expect(rememberedNarrow(memory, 'k', 'c2')).toBe('*');
    expect(rememberedNarrow(withNarrow(memory, 'k', 'c1', ''), 'k', 'c1')).toBeNull();
    for (const narrowed of [null, 'shop', { c1: 7 }, { c1: 'NOT A NAME' }]) {
      const stored = { k: { value: 'c1', narrowed } };
      expect(rememberedNarrow(stored, 'k', 'c1')).toBeNull();
    }
    expect(rememberedNarrow(memory, 'k', '__proto__')).toBeNull();
  });
});
