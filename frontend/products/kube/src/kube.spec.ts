import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import { KUBE_BRAND, KUBE_ICON, KUBE_ID, KUBE_VIEWS, provideKeelKube } from '@globalart/keel-kube';
import { isIconName } from '@globalart/keel/forms';
import { lookup } from '@globalart/keel/meta';
import { injectKeelViews } from '@globalart/keel/renderer';
import { readDump } from '@globalart/keel/testing';

const VIEWS = resolve(__dirname, '../views.json');
const DUMP = resolve(__dirname, '../../../../contracts/dump');
const LOGO = `/brand/${KUBE_ID}/logo.svg`;

describe('@globalart/keel-kube', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('carries the kube id and registers the views views.json names', () => {
    const listed = JSON.parse(readFileSync(VIEWS, 'utf8')) as string[];
    expect(listed).toEqual([
      'kube.cluster.create',
      'kube.cluster.edit',
      'kube.cluster.overview',
      'kube.workload.get',
      'kube.object.get',
      'kube.cluster.rights',
      'kube.autoscaling.overview',
      'kube.flux.overview',
      'kube.secret.get',
      'kube.chart.get',
      'kube.chart.repository.create',
      'kube.chart.repository.edit',
      'kube.object.create',
    ]);
    expect(KUBE_VIEWS.map((view) => view.func)).toEqual(listed);
    TestBed.configureTestingModule({ providers: [provideKeelKube()] });
    const views = TestBed.runInInjectionContext(injectKeelViews);
    expect(views.map((view) => view.func)).toEqual(listed);
    expect(KUBE_ID).toBe('kube');
  });

  it('lets only the pages of resources stand beside a list', () => {
    const beside = KUBE_VIEWS.filter((view) => view.aside).map((view) => view.func);

    expect(beside).toEqual([
      'kube.workload.get',
      'kube.object.get',
      'kube.secret.get',
      'kube.chart.get',
    ]);
  });

  it('carries the brand and the group icon the server answers in /boot', () => {
    const dump = readDump(DUMP, 'admin');
    const product = dump.boot.products.find((entry) => entry.id === KUBE_ID);
    expect(product?.brand.logo).toBe(LOGO);
    const name = product?.brand.name ?? '';
    expect(lookup(dump.catalogues['en']?.messages ?? {}, name)).toBe(KUBE_BRAND);
    const group = dump.boot.menu.find((entry) => entry.product === KUBE_ID);
    expect(group?.id).toBe(KUBE_ID);
    expect(group?.icon).toBe(KUBE_ICON);
    expect(isIconName(KUBE_ICON)).toBe(true);
  });
});
