import {
  inject,
  makeEnvironmentProviders,
  provideAppInitializer,
  type EnvironmentProviders,
} from '@angular/core';
import { KEEL_WEB_SOCKET, KeelClient } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT, KeelScreenComponent } from '@globalart/keel/renderer';
import { mergeMessages, okEnvelope, pageEnvelope, withKeel } from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { NEVER, concat, from, map } from 'rxjs';
import kernel from '../../../../../crates/kernel/i18n/en.json';
import en from '../../../../../products/containers/crates/containers-core/i18n/en.json';
import publish from '../../../../../products/containers/crates/containers-publish/i18n/en.json';
import {
  CONTAINER_GET,
  CONTAINER_TERMINAL,
  FILE_LIST,
  PUBLICATION_LIST,
  type ContainerPage,
  type FileRow,
  type PublicationRow,
} from './container';
import { ContainersContainerComponent } from './container.component';
import {
  FILED,
  FOREIGN,
  HEALTHY,
  HOSTING_OFF_ROWS,
  LOG_LINES,
  LONG_FILE_ROW,
  OPEN_FILE_ROW,
  PENDING_ROW,
  PUBLISHED_ROW,
  REMOVE_PUBLISHED,
  REMOVE_UNPUBLISHED,
  SECRET_FILE_ROW,
  SHOP,
  SILENT,
  TERMINAL_OFFERED,
  TERMINAL_REFUSED,
  UNPUBLISHED_ROW,
  VIOLATOR,
  WAITING_ROW,
} from './container.fixtures';

const REMOVE_PREVIEW = 'containers.container.remove.preview';

const meta: Meta<ContainersContainerComponent> = {
  title: 'Containers/Container',
  component: ContainersContainerComponent,
};

export default meta;
type Story = StoryObj<ContainersContainerComponent>;

function shown(
  page: ContainerPage,
  own: EnvironmentProviders[] = [],
  rows: PublicationRow[] = [],
  removal = REMOVE_UNPUBLISHED,
  files: FileRow[] = [],
): Story {
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } }, ...own],
      }),
      withKeel({
        messages: mergeMessages(en, publish),
        calls: {
          [CONTAINER_GET]: okEnvelope(page),
          [PUBLICATION_LIST]: pageEnvelope(rows),
          [FILE_LIST]: pageEnvelope(files),
          [REMOVE_PREVIEW]: okEnvelope(removal),
        },
      }),
    ],
  };
}

export const Healthy: Story = shown(HEALTHY);

export const Violator: Story = shown(VIOLATOR);

export const Foreign: Story = shown(FOREIGN);

export const SilentServer: Story = shown(SILENT);

const UNSTACKED: ContainerPage = { ...SHOP, project: null };

function publications(...rows: PublicationRow[]): Story {
  return shown(UNSTACKED, [], rows);
}

export const Published: Story = publications(PUBLISHED_ROW, UNPUBLISHED_ROW);

export const CertificatePending: Story = publications(PENDING_ROW, UNPUBLISHED_ROW);

export const PublicationWaiting: Story = publications(PUBLISHED_ROW, UNPUBLISHED_ROW, WAITING_ROW);

export const HostingOff: Story = publications(...HOSTING_OFF_ROWS);

const FED = provideAppInitializer(() => {
  inject(KeelClient).stream = () => concat(from(LOG_LINES), NEVER);
});

export const Log: Story = {
  ...shown(HEALTHY, [FED]),
  play: ({ canvasElement }) => {
    canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')[1]?.click();
  },
};

async function found(root: HTMLElement, selector: string): Promise<HTMLElement> {
  for (let round = 0; round < 100; round++) {
    const element = root.querySelector<HTMLElement>(selector);
    if (element !== null) {
      return element;
    }
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${selector} did not appear`);
}

export const DeletePublished: Story = {
  ...shown(HEALTHY, [], [PUBLISHED_ROW], REMOVE_PUBLISHED),
  play: async ({ canvasElement }) => {
    (await found(canvasElement, '[data-action="remove"]')).click();
    await found(canvasElement.ownerDocument.body, '[role="alertdialog"]');
  },
};

function filed(page: ContainerPage, files: FileRow[], own: EnvironmentProviders[] = []): Story {
  return shown(page, own, [], REMOVE_UNPUBLISHED, files);
}

const FILE_ROWS: FileRow[] = [OPEN_FILE_ROW, SECRET_FILE_ROW, LONG_FILE_ROW];

export const FilesCard: Story = filed(FILED, FILE_ROWS);

export const NoFiles: Story = filed(FILED, []);

export const FilesOfStack: Story = filed(
  HEALTHY,
  FILE_ROWS.map((row) => ({ ...row, canChange: false })),
);

const READ_ONLY = provideAppInitializer(() => {
  const client = inject(KeelClient);
  const describe = client.descriptor.bind(client);
  client.descriptor = (func) =>
    describe(func).pipe(
      map((found) =>
        func === FILE_LIST && found.ui ? { ...found, ui: { ...found.ui, actions: [] } } : found,
      ),
    );
});

export const FilesReadOnly: Story = filed({ ...FILED, canChangeFiles: false }, FILE_ROWS, [
  READ_ONLY,
]);

function editing(row: FileRow, content: string, contentHelp: string): Story {
  const { id, name, target, secret } = row;
  return {
    render: () => ({
      props: { params: { id } },
      template: '<keel-screen func="containers.container.file.edit" [params]="params" />',
    }),
    decorators: [
      moduleMetadata({ imports: [KeelScreenComponent] }),
      withKeel({
        messages: en,
        calls: {
          'containers.container.file.get': okEnvelope({
            id,
            name,
            target,
            secret,
            content,
            contentHelp,
          }),
        },
      }),
    ],
  };
}

export const EditOpenFile: Story = editing(
  OPEN_FILE_ROW,
  'listen = 8080\nworkers = 4\n',
  en.containers.container.file.hint.content,
);

export const EditSecretFile: Story = editing(
  SECRET_FILE_ROW,
  '',
  en.containers.container.file.hint.kept,
);

const TERMINAL_WORDS = mergeMessages(kernel, {
  containers: { terminal: { off: { stopped: 'The container is stopped' } } },
});

const TICKET = {
  ticket: 'ab'.repeat(32),
  path: '/api/v1/pipe',
  expiresAt: '2026-12-25T10:00:30.000Z',
};

const SHELL_OUTPUT = [
  'node@shop-api:/app$ ls',
  'dist  node_modules  package.json  uploads',
  'node@shop-api:/app$ ',
].join('\r\n');

type SessionEnd = 'none' | 'draining';

class StorySocket extends EventTarget {
  binaryType = 'blob';

  constructor(private readonly end: SessionEnd) {
    super();
    setTimeout(() => this.play(), 50);
  }

  send(): void {
    return;
  }

  close(): void {
    return;
  }

  private play(): void {
    this.dispatchEvent(new Event('open'));
    const data = new TextEncoder().encode(SHELL_OUTPUT).buffer;
    this.dispatchEvent(new MessageEvent('message', { data }));
    if (this.end === 'draining') {
      this.dispatchEvent(new CloseEvent('close', { code: 1012, reason: 'draining' }));
    }
  }
}

function dialling(end: SessionEnd): EnvironmentProviders {
  const dial = (): WebSocket => new StorySocket(end) as unknown as WebSocket;
  return makeEnvironmentProviders([{ provide: KEEL_WEB_SOCKET, useValue: dial }]);
}

async function onTerminalTab(canvasElement: HTMLElement): Promise<void> {
  await found(canvasElement, '[role="tab"]');
  canvasElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')[2]?.click();
}

function terminal(page: ContainerPage, end: SessionEnd | null = null): Story {
  return {
    decorators: [
      applicationConfig({
        providers: [
          {
            provide: KEEL_VIEW_CONTEXT,
            useValue: { params: { id: page.id }, principal: { login: 'alice' } },
          },
          dialling(end ?? 'none'),
        ],
      }),
      withKeel({
        messages: mergeMessages(TERMINAL_WORDS, en),
        calls: {
          [CONTAINER_GET]: okEnvelope(page),
          [CONTAINER_TERMINAL]: okEnvelope(TICKET),
          [PUBLICATION_LIST]: pageEnvelope([]),
          [FILE_LIST]: pageEnvelope([]),
        },
      }),
    ],
    play: async ({ canvasElement }) => {
      await onTerminalTab(canvasElement);
      if (end !== null) {
        (await found(canvasElement, 'button.open-terminal')).click();
      }
    },
  };
}

export const Terminal: Story = terminal(TERMINAL_OFFERED);

export const TerminalOpen: Story = terminal(TERMINAL_OFFERED, 'none');

export const TerminalEnded: Story = terminal(TERMINAL_OFFERED, 'draining');

export const TerminalNotAllowed: Story = terminal(TERMINAL_REFUSED);
