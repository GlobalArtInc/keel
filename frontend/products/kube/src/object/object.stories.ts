import { KEEL_WEB_SOCKET, KeelClient } from '@globalart/keel/client';
import type { ConfirmPreview, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { errorEnvelope, keelStoryClient, okEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from, of } from 'rxjs';
import en from '../../../../../products/kube/crates/kube-clusters/i18n/en.json';
import { BESIDE } from '../shared/beside-story.fixtures';
import {
  OBJECT_DELETE_PREVIEW,
  OBJECT_GET,
  OBJECT_YAML,
  POD_TERMINAL,
  type ObjectPage,
} from './object';
import { KubeObjectComponent, type ObjectTab } from './object.component';
import {
  ABSENT,
  BARE_NAMESPACE,
  BARE_NODE,
  CLOSED_YAML,
  CONFIG_MAP,
  EMPTY,
  FOREIGN,
  INGRESS,
  LEFT_OUT,
  LOG_LINES,
  LONG,
  MANAGED_CONFIG_MAP,
  MANAGED_PREVIEW,
  NAMESPACE,
  NODE,
  NODE_EVENTS_LEFT_OUT,
  NOTHING_READ,
  OBJECT_FUNCTIONS,
  OPENED_OBJECT,
  OUTDATED,
  OUTSIDE,
  PARTIAL,
  POD,
  POD_OF_ONE_CONTAINER,
  POD_WITHOUT_PORTS,
  POD_WITHOUT_STATUS,
  POD_WITH_PORTS,
  PREVIEW,
  SECRETS_OFF,
  SERVICE,
  SERVICE_OF_MANY_PORTS,
  SILENT,
  TERMINAL_OFF,
  UNTOLD,
} from './object.fixtures';

const meta: Meta<KubeObjectComponent> = {
  title: 'Kube/Object',
  component: KubeObjectComponent,
};

export default meta;
type Story = StoryObj<KubeObjectComponent>;

const TAB_ORDER: readonly ObjectTab[] = ['overview', 'yaml', 'events', 'logs', 'terminal'];

const TICKET = {
  ticket: 'ab'.repeat(32),
  path: '/api/v1/pipe',
  expiresAt: '2026-12-25T10:00:30.000Z',
};
const OUTPUT = ['/app $ ls', 'dist  node_modules  package.json', '/app $ '].join('\r\n');
const LAST_LINE = '\r\nThe shell has finished\r\n';
const ANSWER_AFTER_MS = 100;

type SessionEnd = 'none' | 'finished' | 'lost';

class StorySocket extends EventTarget {
  binaryType = 'blob';

  constructor(private readonly end: SessionEnd) {
    super();
    setTimeout(() => this.play(), ANSWER_AFTER_MS);
  }

  send(): void {
    return;
  }

  close(): void {
    return;
  }

  private play(): void {
    this.dispatchEvent(new Event('open'));
    this.say(OUTPUT);
    if (this.end === 'finished') {
      this.say(LAST_LINE);
      this.dispatchEvent(new CloseEvent('close', { code: 1000, reason: 'done' }));
    } else if (this.end === 'lost') {
      this.dispatchEvent(new CloseEvent('close', { code: 1006 }));
    }
  }

  private say(text: string): void {
    const data = new TextEncoder().encode(text).buffer;
    this.dispatchEvent(new MessageEvent('message', { data }));
  }
}

async function found(root: HTMLElement, selector: string): Promise<HTMLElement[]> {
  for (let round = 0; round < 100; round++) {
    const matches = root.querySelectorAll<HTMLElement>(selector);
    if (matches.length > 0) {
      return [...matches];
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${selector} did not appear`);
}

function shown(
  page: ObjectPage,
  tab: ObjectTab = 'overview',
  more: Record<string, Envelope> = {},
): Story {
  const calls: Record<string, Envelope> = {
    [OBJECT_GET]: okEnvelope(page),
    [OBJECT_YAML]: okEnvelope(OPENED_OBJECT),
    ...more,
  };
  const given = { messages: en, calls };
  const client = (): KeelClient => {
    const mock = keelStoryClient(given);
    mock.descriptors = () => of(OBJECT_FUNCTIONS);
    mock.stream = () => concat(from(LOG_LINES), NEVER);
    return mock;
  };
  const story: Story = {
    decorators: [
      applicationConfig({
        providers: [
          { provide: KeelClient, useFactory: client },
          {
            provide: KEEL_VIEW_CONTEXT,
            useValue: {
              params: { id: page.object, cluster: page.cluster.id },
              principal: { login: 'anna' },
            },
          },
        ],
      }),
      withKeel(given),
    ],
  };
  if (tab !== 'overview') {
    story.play = async ({ canvasElement }) => {
      (await found(canvasElement, '[role="tab"]'))[TAB_ORDER.indexOf(tab)]?.click();
    };
  }
  return story;
}

function deleting(page: ObjectPage, preview: ConfirmPreview): Story {
  return {
    ...shown(page, 'overview', { [OBJECT_DELETE_PREVIEW]: okEnvelope(preview) }),
    play: async ({ canvasElement }) => {
      (await found(canvasElement, 'button.delete'))[0]?.click();
    },
  };
}

export const Pod: Story = shown(POD);

function beside(page: ObjectPage): Story {
  return { decorators: [...[shown(page).decorators ?? []].flat(), ...BESIDE] };
}

export const PodBesideList: Story = beside(POD);

export const PodOfOneContainerBesideList: Story = beside(POD_OF_ONE_CONTAINER);

export const ServiceBesideList: Story = beside(SERVICE);

export const ServiceOfManyPortsBesideList: Story = beside(SERVICE_OF_MANY_PORTS);

export const PodWithPorts: Story = shown(POD_WITH_PORTS);

export const PodWithPortsBesideList: Story = beside(POD_WITH_PORTS);

export const PodWithoutPorts: Story = shown(POD_WITHOUT_PORTS);

export const PodWithoutStatus: Story = shown(POD_WITHOUT_STATUS);

export const ConfirmDelete: Story = deleting(CONFIG_MAP, PREVIEW);

export const ConfirmDeleteManaged: Story = deleting(MANAGED_CONFIG_MAP, MANAGED_PREVIEW);

export const Service: Story = shown(SERVICE);

export const ConfigMap: Story = shown(CONFIG_MAP);

export const Ingress: Story = shown(INGRESS);

export const ClusterNode: Story = shown(NODE);

export const BareClusterNode: Story = shown(BARE_NODE);

export const Namespace: Story = shown(NAMESPACE);

export const BareNamespace: Story = shown(BARE_NAMESPACE);

export const Empty: Story = shown(EMPTY);

export const LongNames: Story = shown(LONG);

export const UnreadStatusAndManager: Story = shown(UNTOLD);

export const PartialAnswer: Story = shown(PARTIAL);

export const PartialEvents: Story = shown(PARTIAL, 'events');

export const Events: Story = shown(POD, 'events');

export const EventsLeftOut: Story = shown(NODE_EVENTS_LEFT_OUT, 'events');

export const Log: Story = shown(POD, 'logs');

export const Yaml: Story = shown(CONFIG_MAP, 'yaml');

export const YamlReadOnly: Story = shown(POD, 'yaml');

export const YamlClosed: Story = shown(CLOSED_YAML, 'yaml');

export const RefusedOutdated: Story = shown(OUTDATED);

export const RefusedForeign: Story = shown(FOREIGN);

export const RefusedOutside: Story = shown(OUTSIDE);

export const RefusedLeftOut: Story = shown(LEFT_OUT);

export const RefusedNothingRead: Story = shown(NOTHING_READ);

export const RefusedSecretsOff: Story = shown(SECRETS_OFF);

export const RefusedAbsent: Story = shown(ABSENT);

export const RefusedSilent: Story = shown(SILENT);

function session(end: SessionEnd, answer: Envelope = okEnvelope(TICKET)): Story {
  const story = shown(POD, 'terminal', { [POD_TERMINAL]: answer });
  const dial = (): WebSocket => new StorySocket(end) as unknown as WebSocket;
  return {
    decorators: [
      ...[story.decorators ?? []].flat(),
      applicationConfig({ providers: [{ provide: KEEL_WEB_SOCKET, useValue: dial }] }),
    ],
    play: async (context) => {
      await story.play?.(context);
      (await found(context.canvasElement, 'button.open-terminal'))[0]?.click();
    },
  };
}

export const Terminal: Story = shown(POD, 'terminal');

export const TerminalOpen: Story = session('none');

export const TerminalEnded: Story = session('finished');

export const TerminalLost: Story = session('lost');

export const TerminalRefused: Story = session(
  'none',
  errorEnvelope({ code: 'unavailable', key: 'kube.pod.terminal.error.right' }),
);

export const TerminalSwitchedOff: Story = shown(TERMINAL_OFF, 'terminal');
