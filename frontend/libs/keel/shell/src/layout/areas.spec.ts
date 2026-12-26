import type { Boot, BootMenuGroup, BootMenuItem, Level } from '@globalart/keel/meta';
import {
  ACCOUNT_AREA,
  ACCOUNT_KEY,
  SERVER_AREA,
  SETTINGS_AREA,
  areaHolding,
  areaItems,
  areaOfFunc,
  areaOfTrail,
  areasOf,
  branchIn,
  highlightedIn,
  type MenuArea,
} from './areas';

function node(path: string, func: string, extra: Partial<BootMenuItem> = {}): BootMenuItem {
  return { path, func, label: `${func}.title`, ...extra };
}

function group(id: string, product: string | null, items: BootMenuItem[]): BootMenuGroup {
  return { id, product, label: `menu.${id}`, icon: 'server', items };
}

const HOSTING = group('hosting', 'panel', [
  node('hosting/sites', 'hosting.site.list'),
  node('hosting/db', 'hosting.database.list', {
    children: [node('hosting/db/databases', 'hosting.database.list')],
  }),
]);

const ZONES = node('dns/zones', 'dns.zone.browse', {
  own_menu: true,
  switcher: {
    label: 'dns.menu.zone',
    func: 'dns.zone.options',
    param: 'zone',
    all: { func: 'dns.zone.list', label: 'dns.zone.all' },
  },
  children: [node('dns/zones/list', 'dns.zone.browse')],
});

const DNS = group('dns', 'dns', [ZONES]);

const ACCESS = group('access', null, [node('access/users', 'keel.principal.list')]);

const MONITOR = group('monitor', null, [
  node('monitor/problems', 'notify.problem.list'),
  node('monitor/services', 'hosting.service.list', { divided: true }),
]);

const SYSTEM = group('system', null, [node('system/settings', 'settings.list', { divided: true })]);

function boot(level: Level, menu: BootMenuGroup[]): Boot {
  return {
    keel: { version: '0.0.0', api: 1 },
    products: [],
    brand: { name: 'brand', hue: 0, chroma: 0 },
    principal: { id: '1', login: 'root', level, account: '1', lang: 'en', totp: false },
    menu,
    dashboard: [],
    views: [],
    meta: 'meta',
  };
}

const MENU = [HOSTING, DNS, ACCESS, MONITOR, SYSTEM];

function outline(areas: readonly MenuArea[]) {
  return areas.map((area) => [
    area.id,
    area.label,
    area.platform,
    area.lists.map((list) => list.map((item) => item.func)),
  ]);
}

function idsOf(areas: readonly MenuArea[]) {
  return areas.map((area) => area.id);
}

describe('the areas of the menu', () => {
  const admin = areasOf(boot('admin', MENU));

  it('are the product groups, their own sections, Server and Settings for an admin', () => {
    expect(outline(admin)).toEqual([
      ['hosting', 'menu.hosting', false, [['hosting.site.list', 'hosting.database.list']]],
      ['dns/zones', 'dns.zone.browse.title', false, [['dns.zone.browse']]],
      [SERVER_AREA, 'menu.monitor', true, [['notify.problem.list', 'hosting.service.list']]],
      [SETTINGS_AREA, 'menu.system', true, [['keel.principal.list', 'settings.list']]],
    ]);
    expect(admin[1].section).toBe(ZONES);
  });

  it('are the same for an owner', () => {
    expect(areasOf(boot('owner', MENU))).toEqual(admin);
  });

  it('gather the platform into Account without lines of Server below an admin', () => {
    const areas = areasOf(boot('user', MENU));
    expect(idsOf(areas)).toEqual(['hosting', 'dns/zones', ACCOUNT_AREA]);
    const [, , account] = areas;
    expect(account.label).toBe(ACCOUNT_KEY);
    expect(account.icon).toBe('user-cog');
    expect(account.platform).toBe(true);
    expect(account.lists.map((list) => list.map((item) => item.divided === true))).toEqual([
      [false, false],
      [false, true],
    ]);
  });

  it('join Account to the only product area', () => {
    expect(outline(areasOf(boot('reseller', [HOSTING, ACCESS, MONITOR, SYSTEM])))).toEqual([
      [
        'hosting',
        'menu.hosting',
        false,
        [
          ['hosting.site.list', 'hosting.database.list'],
          ['notify.problem.list', 'hosting.service.list'],
          ['keel.principal.list', 'settings.list'],
        ],
      ],
    ]);
  });

  it('split a group with plain items and an own section in two', () => {
    const mixed = group('mixed', 'demo', [node('demo/notes', 'note.list'), ZONES]);
    expect(idsOf(areasOf(boot('admin', [mixed])))).toEqual(['mixed', 'dns/zones']);
  });

  it('put an unknown platform group into Settings and keep a platform section apart', () => {
    const plugin = group('plugin', null, [
      node('plugin/page', 'plugin.page'),
      node('plugin/fleet', 'fleet.list', {
        own_menu: true,
        children: [node('plugin/fleet/list', 'fleet.list')],
      }),
    ]);
    expect(outline(areasOf(boot('admin', [ACCESS, plugin])))).toEqual([
      [SETTINGS_AREA, 'menu.access', true, [['keel.principal.list', 'plugin.page']]],
      ['plugin/fleet', 'fleet.list.title', true, [['fleet.list']]],
    ]);
  });

  it('own their functions, the list of all included', () => {
    expect(areaOfFunc(admin, 'dns.zone.list')?.id).toBe('dns/zones');
    expect(areaItems(admin[0]).map((item) => item.path)).toEqual(['hosting/sites', 'hosting/db']);
    expect(branchIn(admin[0], 'hosting.database.list')?.path).toBe('hosting/db');
    expect(branchIn(admin[0], 'hosting.site.list')).toBeNull();
  });
});

describe('which area is open', () => {
  const areas = areasOf(boot('admin', MENU));

  it('the one with the active function', () => {
    expect(areaOfTrail(areas, ['settings.list'])?.id).toBe(SETTINGS_AREA);
  });

  it('else the one of the nearest earlier tab of the block', () => {
    expect(areaOfTrail(areas, ['hosting.site.edit', 'dns.zone.browse'])?.id).toBe('dns/zones');
  });

  it('else the one whose function names start most alike', () => {
    expect(areaOfTrail(areas, ['hosting.site.edit'])?.id).toBe('hosting');
    expect(areaOfTrail(areas, ['hosting.service.log'])?.id).toBe(SERVER_AREA);
  });

  it('counts a tab to an area only by a function that the area has', () => {
    expect(areaHolding(areas, ['hosting.site.edit'])).toBeNull();
    expect(areaHolding(areas, ['hosting.site.edit', 'dns.zone.list'])?.id).toBe('dns/zones');
  });

  it('none for an unknown name or an empty trail', () => {
    expect(areaOfTrail(areas, ['mystery.page'])).toBeNull();
    expect(areaOfTrail(areas, [])).toBeNull();
  });

  it('highlights a leaf and nothing on the list of all', () => {
    expect(highlightedIn(areas[1], ['dns.zone.edit', 'dns.zone.browse'])).toBe('dns.zone.browse');
    expect(highlightedIn(areas[1], ['dns.zone.list', 'dns.zone.browse'])).toBeNull();
  });
});
