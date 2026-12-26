import { TestBed } from '@angular/core/testing';
import { KeelClient } from '@globalart/keel/client';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { forwardCommand } from './forward';
import type { ObjectPage, Port } from './object';
import { SERVICE } from './object.fixtures';
import { KubeObjectOverviewComponent } from './overview.component';

type Refused = [string, ObjectPage];

function port(number: number, protocol = 'TCP'): Port {
  return { name: null, port: number, target: null, protocol, node: null };
}

function without(key: string): ObjectPage['facts'] {
  return SERVICE.facts.filter((fact) => fact.key !== key);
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
    ['another kind', { ...SERVICE, kind: 'Pod' }],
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
    ['a namespace that a shell would read', { ...SERVICE, namespace: 'shop$(id)' }],
  ])('gives none for %s', (_, page) => {
    expect(forwardCommand(page)).toBeNull();
  });

  it('stands with its note under the table of ports', () => {
    TestBed.configureTestingModule({
      imports: [KubeObjectOverviewComponent],
      providers: [providePhoenixIcons(), { provide: KeelClient, useValue: new KeelMockClient() }],
    });
    const fixture = TestBed.createComponent(KubeObjectOverviewComponent);
    fixture.componentRef.setInput('page', SERVICE);
    fixture.componentRef.setInput('screens', new Set<string>());
    fixture.detectChanges();
    const element: HTMLElement = fixture.nativeElement;
    const block = element.querySelector('[data-section="ports"] keel-kube-object-table ~ .forward');

    expect(block?.querySelector('code')?.textContent).toBe(forwardCommand(SERVICE));
    expect(block?.querySelector('.forward-note')?.textContent?.trim()).toBe(
      'kube.object.view.forward.note',
    );
  });
});
