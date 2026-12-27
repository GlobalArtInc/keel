import { TestBed } from '@angular/core/testing';
import { KeelClient } from '@globalart/keel/client';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { forwardCommand } from './forward';
import type { ContainerPort, ObjectPage, Port } from './object';
import { POD, POD_WITHOUT_PORTS, POD_WITH_PORTS, SERVICE } from './object.fixtures';
import { KubeObjectOverviewComponent } from './overview.component';

type Refused = [string, ObjectPage];

function port(number: number, protocol = 'TCP'): Port {
  return { name: null, port: number, target: null, protocol, node: null };
}

function without(key: string): ObjectPage['facts'] {
  return SERVICE.facts.filter((fact) => fact.key !== key);
}

function podOf(...ports: ContainerPort[]): ObjectPage {
  return { ...POD, containers: [{ ...POD.containers[1], ports }] };
}

function overview(page: ObjectPage): HTMLElement {
  TestBed.configureTestingModule({
    imports: [KubeObjectOverviewComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: new KeelMockClient() }],
  });
  const fixture = TestBed.createComponent(KubeObjectOverviewComponent);
  fixture.componentRef.setInput('page', page);
  fixture.componentRef.setInput('screens', new Set<string>());
  fixture.detectChanges();
  return fixture.nativeElement;
}

describe('the command that opens a service on your own computer', () => {
  it('raises the ports below 1024 and keeps the others', () => {
    expect(forwardCommand(SERVICE)).toBe(
      'kubectl -n shop port-forward service/checkout 8080:80 9090:9090',
    );
  });

  it('takes TCP ports only and the next free local port instead of a repeated one', () => {
    const ports = [port(8080), port(53, 'UDP'), port(80), port(8081)];

    expect(forwardCommand({ ...SERVICE, ports })).toBe(
      'kubectl -n shop port-forward service/checkout 8080:8080 8081:80 8082:8081',
    );
  });

  it('takes the first eight ports', () => {
    const ports = [1, 2, 3, 4, 5, 6, 7, 8, 9].map((turn) => port(3000 + turn));

    expect(forwardCommand({ ...SERVICE, ports })).toBe(
      'kubectl -n shop port-forward service/checkout 3001:3001 3002:3002 3003:3003 3004:3004 3005:3005 3006:3006 3007:3007 3008:3008',
    );
  });

  it.each<Refused>([
    ['another kind', { ...SERVICE, kind: 'Endpoints' }],
    [
      'an external name',
      {
        ...SERVICE,
        facts: [
          ...without('kube.object.fact.type'),
          { key: 'kube.object.fact.type', value: 'ExternalName', mono: false, open: null },
        ],
      },
    ],
    ['no selector', { ...SERVICE, facts: without('kube.object.fact.selector') }],
    ['no TCP port', { ...SERVICE, ports: [port(53, 'UDP')] }],
    ['no namespace', { ...SERVICE, namespace: null }],
    ['a name that a shell would read', { ...SERVICE, name: 'checkout;id' }],
    ['a name that starts like an option', { ...SERVICE, name: '-checkout' }],
    ['a name with a dot', { ...SERVICE, name: 'checkout.shop' }],
    ['a name longer than a label', { ...SERVICE, name: 'a'.repeat(64) }],
    ['a namespace that a shell would read', { ...SERVICE, namespace: 'shop$(id)' }],
  ])('gives none for %s', (_, page) => {
    expect(forwardCommand(page)).toBeNull();
  });

  it('stands with its note under the table of ports', () => {
    const element = overview(SERVICE);
    const block = element.querySelector('[data-section="ports"] keel-kube-object-table ~ .forward');

    expect(block?.querySelector('code')?.textContent).toBe(forwardCommand(SERVICE));
    expect(block?.querySelector('.forward-note')?.textContent?.trim()).toBe(
      'kube.object.view.forward.note',
    );
  });
});

describe('the command that opens a pod on your own computer', () => {
  it('names the TCP ports of all containers once', () => {
    expect(forwardCommand(POD_WITH_PORTS)).toBe(
      'kubectl -n shop port-forward pod/checkout-6d9f7c-p7d5s 8080:8080 8081:80',
    );
  });

  it.each([`checkout.${'a'.repeat(244)}`, 'a'.repeat(64)])('takes the long name %s', (name) => {
    expect(forwardCommand({ ...POD_WITH_PORTS, name })).toContain(` pod/${name} `);
  });

  it.each<Refused>([
    ['a pod that has done its work', { ...POD_WITH_PORTS, phase: 'Succeeded' }],
    ['a pod that has failed', { ...POD_WITH_PORTS, phase: 'Failed' }],
    ['no ports', POD_WITHOUT_PORTS],
    ['no TCP port', podOf({ name: 'dns', port: 53, protocol: 'UDP' })],
    ['a name longer than a subdomain', { ...POD_WITH_PORTS, name: 'a'.repeat(254) }],
    ['a name with an empty part', { ...POD_WITH_PORTS, name: 'checkout..shop' }],
    ['a name that a shell would read', { ...POD_WITH_PORTS, name: 'checkout;id' }],
    ['a name with a second line', { ...POD_WITH_PORTS, name: 'checkout\nid' }],
    ['a name that starts like an option', { ...POD_WITH_PORTS, name: '-checkout' }],
    ['a namespace with a dot', { ...POD_WITH_PORTS, namespace: 'shop.eu' }],
  ])('gives none for %s', (_, page) => {
    expect(forwardCommand(page)).toBeNull();
  });

  it('stands with its own note under the containers, which name their ports', () => {
    const element = overview(POD_WITH_PORTS);
    const card = element.querySelector('[data-section="containers"]');

    expect(card?.querySelector('.forward code')?.textContent).toBe(forwardCommand(POD_WITH_PORTS));
    expect(card?.querySelector('.forward-note')?.textContent?.trim()).toBe(
      'kube.object.view.forward.podNote',
    );
    expect(card?.querySelector('[data-row="checkout"]')?.textContent).toContain(
      'kube.object.view.ports: 8080/TCP http, 53/UDP dns',
    );
    expect(element.querySelector('[data-section="ports"]')).toBeNull();
  });

  it('puts the ports of a lone container among its facts, and no line without them', () => {
    const line = '[data-detail="ports"]';
    const lone = podOf({ name: null, port: 8080, protocol: 'TCP' });

    expect(overview(lone).querySelector(line)?.textContent?.trim()).toBe('8080/TCP');
    TestBed.resetTestingModule();
    expect(overview(podOf()).querySelector(line)).toBeNull();
  });
});
