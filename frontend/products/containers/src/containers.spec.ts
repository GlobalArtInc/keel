import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import {
  CONTAINERS_BRAND,
  CONTAINERS_ICON,
  CONTAINERS_ID,
  CONTAINERS_VIEWS,
  provideKeelContainers,
} from '@globalart/keel-containers';
import { isIconName } from '@globalart/keel/forms';
import { lookup } from '@globalart/keel/meta';
import { injectKeelViews } from '@globalart/keel/renderer';
import { readDump } from '@globalart/keel/testing';

const VIEWS = resolve(__dirname, '../views.json');
const DUMP = resolve(__dirname, '../../../../contracts/dump');
const LOGO = `/brand/${CONTAINERS_ID}/logo.svg`;

describe('@globalart/keel-containers', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('carries the containers id and registers the views views.json names', () => {
    const listed = JSON.parse(readFileSync(VIEWS, 'utf8')) as string[];
    expect(listed).toEqual([
      'containers.container.create',
      'containers.container.get',
      'containers.stack.save',
      'containers.stack.get',
      'containers.server.create',
    ]);
    expect(CONTAINERS_VIEWS.map((view) => view.func)).toEqual(listed);
    TestBed.configureTestingModule({ providers: [provideKeelContainers()] });
    const views = TestBed.runInInjectionContext(injectKeelViews);
    expect(views.map((view) => view.func)).toEqual(listed);
    expect(CONTAINERS_ID).toBe('containers');
  });

  it('carries the brand and the group icon the server answers an administrator in /boot', () => {
    const dump = readDump(DUMP, 'admin');
    const product = dump.boot.products.find((entry) => entry.id === CONTAINERS_ID);
    expect(product?.brand.logo).toBe(LOGO);
    const name = product?.brand.name ?? '';
    expect(lookup(dump.catalogues['en']?.messages ?? {}, name)).toBe(CONTAINERS_BRAND);
    const group = dump.boot.menu.find((entry) => entry.product === CONTAINERS_ID);
    expect(group?.id).toBe(CONTAINERS_ID);
    expect(group?.icon).toBe(CONTAINERS_ICON);
    expect(isIconName(CONTAINERS_ICON)).toBe(true);
  });
});
