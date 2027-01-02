import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createEnvironmentInjector, EnvironmentInjector } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { KEEL_VIEWS } from '@globalart/keel/renderer';
import { SHELL_PRODUCTS } from './products';

const DEMO_VIEWS = resolve(__dirname, '../../../products/demo/views.json');

describe('the products of the shell application', () => {
  it('lists demo, dns, kube, panel, containers, guard and vm, the dns chunk resolving no custom view, the kube and containers chunks their own screens and the panel chunk the file manager, the configuration editor, the screens of the app catalog, of the sites and of a mail domain the guard chunk the firewall screen and the vm chunk the screen of a new machine', async () => {
    expect(SHELL_PRODUCTS.map((product) => product.id)).toEqual([
      'demo',
      'dns',
      'kube',
      'panel',
      'containers',
      'guard',
      'vm',
    ]);
    const resolved: string[][] = [];
    for (const product of SHELL_PRODUCTS.slice(1)) {
      const providers = await product.load();
      const injector = createEnvironmentInjector([providers], TestBed.inject(EnvironmentInjector));
      resolved.push(
        injector
          .get(KEEL_VIEWS)
          .flat()
          .map((view) => view.func),
      );
    }
    expect(resolved).toEqual([
      [],
      [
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
      ],
      [
        'hosting.app.about',
        'hosting.app.install',
        'hosting.app.show',
        'hosting.file-manager',
        'hosting.site.config-editor',
        'hosting.app.catalog',
        'hosting.mail.domain.check',
        'hosting.mail.domain.create',
        'hosting.site.list',
      ],
      [
        'containers.container.create',
        'containers.container.get',
        'containers.stack.save',
        'containers.stack.get',
        'containers.server.create',
      ],
      ['guard.firewall'],
      ['vm.machine.create'],
    ]);
  });

  it('lists demo, whose chunk resolves the views its views.json names', async () => {
    const providers = await SHELL_PRODUCTS[0].load();
    const injector = createEnvironmentInjector([providers], TestBed.inject(EnvironmentInjector));
    const views = injector.get(KEEL_VIEWS).flat();
    const listed = JSON.parse(readFileSync(DEMO_VIEWS, 'utf8')) as string[];
    expect(views.map((view) => view.func)).toEqual(listed);
  });
});
