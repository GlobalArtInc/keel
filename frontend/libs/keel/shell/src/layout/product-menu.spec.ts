import type { BootMenuGroup, BootMenuItem, BootSwitcher } from '@globalart/keel/meta';
import {
  destinationOf,
  firstKnown,
  highlightedFunc,
  parseMemory,
  pickValue,
  productEntries,
  rememberedBranch,
  rememberedNarrow,
  rememberedValue,
  settledValue,
  shownSection,
  splitAtDividers,
  switcherLinks,
  withBranch,
  withNarrow,
  withValue,
  type ChoiceList,
  type Scope,
} from './product-menu';
import { itemLeaves, leavesOf, sectionOf } from './sidebar';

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

const MENU: BootMenuGroup[] = [
  { id: 'kube', product: 'kube', label: 'menu.kube', icon: 'cloud', items: [SECTION] },
  {
    id: 'hosting',
    product: 'panel',
    label: 'menu.hosting',
    icon: 'server',
    items: [node('hosting/sites', 'hosting.site.list')],
  },
];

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

describe('which menu is shown', () => {
  it('the section of the active function', () => {
    expect(shownSection(MENU, ['kube.pod.list'])).toBe(SECTION);
    expect(sectionOf(MENU, 'kube.pod.list')).toBe(SECTION);
  });

  it('else the section of the nearest earlier tab of the block', () => {
    expect(shownSection(MENU, ['hosting.site.list', 'kube.pod.list'])).toBe(SECTION);
  });

  it('else the section of the product the function name starts with', () => {
    expect(shownSection(MENU, ['kube.cluster.create'])).toBe(SECTION);
  });

  it('else the general menu', () => {
    expect(shownSection(MENU, ['hosting.site.list'])).toBeNull();
    expect(shownSection(MENU, [])).toBeNull();
  });
});

describe('the entries of a product menu', () => {
  it('highlights the active function, else the nearest earlier tab of the block', () => {
    expect(highlightedFunc(SECTION, ['kube.node.list', 'kube.pod.list'])).toBe('kube.node.list');
    expect(highlightedFunc(SECTION, ['kube.pod.get', 'kube.pod.list'])).toBe('kube.pod.list');
    expect(highlightedFunc(SECTION, ['kube.cluster.create'])).toBeNull();
  });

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
  it('keeps the value and the branches of a section and reads anything else as nothing', () => {
    const memory = withBranch(withValue({}, 'kube/resources', 'c1'), 'kube/resources', 'a', true);
    const stored = parseMemory(JSON.stringify({ v: 1, sections: memory }));
    expect(rememberedValue(stored, 'kube/resources')).toBe('c1');
    expect(rememberedBranch(stored, 'kube/resources', 'a')).toBe(true);
    expect(rememberedBranch(stored, 'kube/resources', 'b')).toBe(false);
    expect(parseMemory('nonsense')).toEqual({});
    expect(parseMemory('{"v":1,"sections":{"a":{"value":2,"branches":{}}}}')).toEqual({});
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
      const stored = { k: { value: 'c1', branches: {}, narrowed } };
      expect(rememberedNarrow(stored, 'k', 'c1')).toBeNull();
    }
    expect(rememberedNarrow(memory, 'k', '__proto__')).toBeNull();
  });
});
