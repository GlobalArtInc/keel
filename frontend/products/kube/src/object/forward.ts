import type { ObjectPage, Port } from './object';

export type Forwardable = Pick<ObjectPage, 'kind' | 'name' | 'namespace' | 'facts' | 'ports'>;

const DNS_LABEL = /^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$/;
const TYPE_FACT = 'kube.object.fact.type';
const SELECTOR_FACT = 'kube.object.fact.selector';
const EXTERNAL_NAME = 'ExternalName';
const PORTS_CAP = 8;
const FIRST_OPEN_PORT = 1024;
const RAISED_BY = 8000;

function pairs(ports: readonly Port[]): string[] {
  const taken = new Set<number>();
  return ports.map(({ port }) => {
    let local = port < FIRST_OPEN_PORT ? port + RAISED_BY : port;
    while (taken.has(local)) {
      local += 1;
    }
    taken.add(local);
    return `${local}:${port}`;
  });
}

export function forwardCommand(page: Forwardable): string | null {
  const { kind, name, namespace, facts } = page;
  const external = facts.some((fact) => fact.key === TYPE_FACT && fact.value === EXTERNAL_NAME);
  const selecting = facts.some((fact) => fact.key === SELECTOR_FACT);
  if (kind !== 'Service' || external || !selecting) {
    return null;
  }
  if (namespace === null || !DNS_LABEL.test(namespace) || !DNS_LABEL.test(name)) {
    return null;
  }
  const ports = page.ports.filter((port) => port.protocol === 'TCP').slice(0, PORTS_CAP);
  return ports.length === 0
    ? null
    : `kubectl -n ${namespace} port-forward service/${name} ${pairs(ports).join(' ')}`;
}
