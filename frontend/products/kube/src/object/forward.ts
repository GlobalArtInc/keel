import type { ContainerPort, ObjectPage } from './object';

export type Forwardable = Pick<
  ObjectPage,
  'kind' | 'name' | 'namespace' | 'phase' | 'facts' | 'containers' | 'ports'
>;

type Numbered = Pick<ContainerPort, 'port' | 'protocol'>;

const DNS_LABEL = /^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$/;
const DNS_SUBDOMAIN = /^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$/;
const SUBDOMAIN_MAX = 253;
const TYPE_FACT = 'kube.object.fact.type';
const SELECTOR_FACT = 'kube.object.fact.selector';
const EXTERNAL_NAME = 'ExternalName';
const FINISHED_PHASES: readonly (string | null)[] = ['Succeeded', 'Failed'];
const PORTS_CAP = 8;
const FIRST_OPEN_PORT = 1024;
const RAISED_BY = 8000;

function pairs(ports: readonly number[]): string[] {
  const taken = new Set<number>();
  return ports.map((port) => {
    let local = port < FIRST_OPEN_PORT ? port + RAISED_BY : port;
    while (taken.has(local)) {
      local += 1;
    }
    taken.add(local);
    return `${local}:${port}`;
  });
}

function commandFor(
  target: string,
  namespace: string | null,
  ports: readonly Numbered[],
): string | null {
  if (namespace === null || !DNS_LABEL.test(namespace)) {
    return null;
  }
  const open = ports.filter(({ protocol }) => protocol === 'TCP').map(({ port }) => port);
  const shown = [...new Set(open)].slice(0, PORTS_CAP);
  return shown.length === 0
    ? null
    : `kubectl -n ${namespace} port-forward ${target} ${pairs(shown).join(' ')}`;
}

function serviceCommand({ name, namespace, facts, ports }: Forwardable): string | null {
  const external = facts.some((fact) => fact.key === TYPE_FACT && fact.value === EXTERNAL_NAME);
  const selecting = facts.some((fact) => fact.key === SELECTOR_FACT);
  return external || !selecting || !DNS_LABEL.test(name)
    ? null
    : commandFor(`service/${name}`, namespace, ports);
}

function podCommand({ name, namespace, phase, containers }: Forwardable): string | null {
  const named = name.length <= SUBDOMAIN_MAX && DNS_SUBDOMAIN.test(name);
  return FINISHED_PHASES.includes(phase) || !named
    ? null
    : commandFor(
        `pod/${name}`,
        namespace,
        containers.flatMap((container) => container.ports),
      );
}

export function forwardCommand(page: Forwardable): string | null {
  switch (page.kind) {
    case 'Service':
      return serviceCommand(page);
    case 'Pod':
      return podCommand(page);
    default:
      return null;
  }
}
