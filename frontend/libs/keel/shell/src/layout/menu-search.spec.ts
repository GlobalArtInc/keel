import type { BootMenuItem } from '@globalart/keel/meta';
import { hitSources, searchHits, type HitSource } from './menu-search';
import { productEntries } from './product-menu';

function node(path: string, func: string, extra: Partial<BootMenuItem> = {}): BootMenuItem {
  return { path, func, label: `${func}.title`, ...extra };
}

function source(func: string, label: string, place: string): HitSource {
  return { area: 'hosting', key: func, func, url: `/s/${func}`, icon: null, label, place };
}

const SOURCES: HitSource[] = [
  source('hosting.user.list', 'Users', 'Hosting'),
  source('hosting.database.user.list', 'Users', 'Hosting, DB'),
  source('keel.principal.list', 'Users', 'Settings, Users'),
];

function funcs(query: string, sources: readonly HitSource[] = SOURCES): string[] {
  return searchHits(query, sources).map((hit) => hit.func);
}

describe('what a search looks through', () => {
  const entries = productEntries(
    [
      node('hosting/sites', 'hosting.site.list', { icon: 'globe' }),
      node('hosting/db', 'hosting.database.list', {
        label: 'Databases',
        icon: 'database',
        children: [node('hosting/db/users', 'hosting.database.user.list', { icon: 'users' })],
      }),
    ],
    (key) => key,
    [],
    null,
  );

  it('takes the leaves, with the icon and the name of their branch', () => {
    expect(
      hitSources('hosting', 'Hosting', entries).map(({ func, icon, place }) => [func, icon, place]),
    ).toEqual([
      ['hosting.site.list', 'globe', 'Hosting'],
      ['hosting.database.user.list', 'database', 'Hosting, Databases'],
    ]);
  });

  it('leaves out an area without a name and a branch named as its area', () => {
    expect(hitSources('hosting', null, entries).map((found) => found.place)).toEqual([
      '',
      'Databases',
    ]);
    expect(hitSources('db', 'Databases', entries).map((found) => found.place)).toEqual([
      'Databases',
      'Databases',
    ]);
  });
});

describe('what a branch grows', () => {
  const entries = productEntries(
    [
      node('kube/resources/custom', 'kube.definition.list', {
        label: 'Custom',
        icon: 'puzzle',
        growth: { func: 'kube.custom.options', to: 'kube.custom.list', param: 'kind' },
        children: [node('kube/resources/custom/definitions', 'kube.definition.list')],
      }),
    ],
    (key) => key,
    [],
    { param: 'cluster', value: 'c1' },
    {
      list: () => ({
        choices: [
          { value: 'certificates.cert-manager.io', label: 'Certificate', group: 'cert-manager.io' },
          { value: 'issuers.cert-manager.io', label: 'Issuer', group: 'cert-manager.io' },
        ],
        complete: true,
        failure: null,
      }),
      rows: [],
    },
  );

  it('is found by the kind or the group, with the area and the group as the place', () => {
    const sources = hitSources('kube', 'Kubernetes', entries);
    expect(searchHits('cert-manager', sources).map((hit) => [hit.key, hit.place])).toEqual([
      ['kube.custom.list|certificates.cert-manager.io', 'Kubernetes, cert-manager.io'],
      ['kube.custom.list|issuers.cert-manager.io', 'Kubernetes, cert-manager.io'],
    ]);
  });
});

describe('what a search finds', () => {
  it('every item of the name, in the order of the menu', () => {
    expect(searchHits('USERS', SOURCES).map((hit) => hit.place)).toEqual([
      'Hosting',
      'Hosting, DB',
      'Settings, Users',
    ]);
  });

  it('words spread over the place and the name', () => {
    expect(funcs(' db users ')).toEqual(['hosting.database.user.list']);
  });

  it('a name starting with the query before one holding it, and the place last', () => {
    const sources = [
      source('by.place', 'Keys', 'Users'),
      source('by.middle', 'Database users', 'Hosting'),
      source('by.start', 'Users', 'Hosting'),
    ];
    expect(funcs('users', sources)).toEqual(['by.start', 'by.middle', 'by.place']);
  });

  it('a name cut at what matched', () => {
    const sources = [source('by.name', 'Users of users', 'Hosting')];
    expect(searchHits('users', sources)[0].parts).toEqual([
      { text: 'Users', match: true },
      { text: ' of ', match: false },
      { text: 'users', match: true },
    ]);
    expect(searchHits('host', sources)[0].parts).toEqual([
      { text: 'Users of users', match: false },
    ]);
  });

  it('nothing for an empty query', () => {
    expect(searchHits('  ', SOURCES)).toEqual([]);
  });
});
