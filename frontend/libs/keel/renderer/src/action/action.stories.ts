import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import { lookup, type Descriptor } from '@globalart/keel/meta';
import { KEEL_BOOT, keelDump, okEnvelope, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, waitFor } from 'storybook/test';
import { KeelActionRunner } from './runner';

const DATABASES: Descriptor = {
  keel: 1,
  name: 'demo.database.list',
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  params: { type: 'object' },
  result: { type: 'object' },
  ui: {
    title: 'demo.database.list.title',
    columns: [{ key: 'name', type: 'text', primary: true }],
    actions: [
      {
        id: 'drop',
        role: 'button',
        function: 'demo.database.drop',
        params: { id: '$id' },
        confirm: { destructive: true, input: 'name' },
      },
    ],
    row_actions: ['drop'],
  },
};

const MESSAGES = {
  keel: { confirm: { name: 'Type {name} to confirm', one: '{action}? This cannot be undone.' } },
  demo: { database: { action: { drop: 'Drop database' } } },
};

@Component({
  selector: 'keel-story-drop',
  template: `<button type="button" (click)="open()">Drop database</button>`,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
class DropStoryComponent {
  private readonly runner = inject(KeelActionRunner);

  protected open(): void {
    void this.runner.run({
      descriptor: DATABASES,
      action: DATABASES.ui?.actions?.[0] ?? { id: 'drop', role: 'button' },
      rows: [{ id: '01J8A0000000000000000000D1', name: 'wfs_staging' }],
    });
  }
}

const COMPONENTS: Descriptor = {
  ...DATABASES,
  name: 'keel.component.list',
  module: 'keel',
  ui: {
    title: 'keel.component.list.title',
    columns: [{ key: 'name', type: 'text', primary: true }],
  },
};

const PREVIEW = {
  title: 'Turn off Web server',
  banner:
    'Nothing is stopped or deleted. 2 sites keep working, their certificates are renewed and scheduled backups are made. Turn it on again here at any time.',
  text: 'Hidden from everyone in the menu, on the home page and in forms. Problems about them are no longer reported.',
  items: [
    'Sites, Certificates, Server configuration',
    'FTP accounts, they need Web server',
    'Backups, Schedules, they need Web server',
  ],
};

@Component({
  selector: 'keel-story-turn-off',
  template: `<button type="button" (click)="open()">Turn off</button>`,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
class TurnOffStoryComponent {
  private readonly runner = inject(KeelActionRunner);

  protected open(): void {
    void this.runner.run({
      descriptor: COMPONENTS,
      action: {
        id: 'off',
        role: 'group',
        function: 'keel.component.off',
        confirm: { from: 'keel.component.preview' },
      },
      rows: [{ id: 'hosting.site', name: 'Web server' }],
    });
  }
}

const STOPPING = {
  title: 'Turn off FTP server',
  banner:
    'vsftpd stops now and stays stopped after a restart of the server. Accounts, passwords and files are kept.',
  banner_status: 'warning',
  items: [
    '4 FTP accounts can no longer sign in',
    'FTP accounts leaves the menu for everyone',
    'Problems about it are no longer reported',
  ],
  option: {
    param: 'keep',
    label: 'Only hide it, keep vsftpd running',
    hint: 'FTP accounts keep signing in',
    content: { items: ['FTP accounts leaves the menu for everyone'] },
  },
};

const meta: Meta = {
  title: 'Renderer/Action',
  decorators: [moduleMetadata({ imports: [DropStoryComponent, TurnOffStoryComponent] })],
  parameters: { layout: 'padded' },
  render: () => ({ template: '<keel-story-drop />' }),
};

export default meta;
type Story = StoryObj;

export const ConfirmByName: Story = {
  decorators: [
    withKeel({
      boot: KEEL_BOOT.one,
      calls: { 'demo.database.drop': okEnvelope({}) },
      messages: MESSAGES,
    }),
  ],
  play: async ({ canvasElement }) => {
    canvasElement.querySelector('button')?.click();
    await waitFor(() => expect(document.querySelector('phx-confirm')).not.toBeNull());
    const input = document.querySelector<HTMLInputElement>('phx-confirm input');
    await userEvent.type(input as HTMLInputElement, 'wfs_stag');
    const button = document.querySelector<HTMLButtonElement>('phx-confirm .buttons button');
    await expect(button?.disabled).toBe(true);
  },
};

export const ConfirmFromServer: Story = {
  render: () => ({ template: '<keel-story-turn-off />' }),
  decorators: [
    withKeel({
      calls: {
        'keel.component.preview': okEnvelope(PREVIEW),
        'keel.component.off': okEnvelope({ ids: ['hosting.site'], changed: true }),
      },
      messages: { keel: { component: { action: { off: 'Turn off' } } } },
    }),
  ],
  play: async ({ canvasElement }) => {
    canvasElement.querySelector('button')?.click();
    await waitFor(() => expect(document.querySelector('phx-confirm')).not.toBeNull());
    const dialog = document.querySelector('phx-confirm') as HTMLElement;
    await expect(dialog.querySelector('.title')).toHaveTextContent(PREVIEW.title);
    await expect(dialog.querySelector('phx-banner')).toHaveTextContent(/2 sites keep working/);
    await expect(dialog.querySelectorAll('.item')).toHaveLength(PREVIEW.items.length);
    await expect(dialog.querySelector('.buttons button')).toHaveTextContent('Turn off');
  },
};

@Component({
  selector: 'keel-story-drop-many',
  template: `<button type="button" (click)="open()">Drop database</button>`,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
class DropManyStoryComponent {
  private readonly runner = inject(KeelActionRunner);

  protected open(): void {
    void this.runner.run({
      descriptor: DATABASES,
      action: {
        id: 'drop',
        role: 'delete',
        function: 'demo.database.drop',
        confirm: { destructive: true, input: 'count' },
      },
      rows: [{ id: '01J8A0000000000000000000D1', name: 'wfs_staging' }],
    });
  }
}

function russianCount(): string {
  const count = lookup(keelDump('admin').catalogues['ru']?.messages ?? {}, 'keel.confirm.count');
  if (count === undefined) {
    throw new Error('the dump has no Russian keel.confirm.count');
  }
  return count;
}

export const ConfirmByCountInRussian: Story = {
  decorators: [
    moduleMetadata({ imports: [DropManyStoryComponent] }),
    (story) =>
      withKeel({
        boot: KEEL_BOOT.one,
        calls: { 'demo.database.drop': okEnvelope({}) },
        messages: {
          demo: { database: { action: { drop: 'Drop database' } } },
          keel: { confirm: { count: russianCount() } },
        },
      })(story),
  ],
  render: () => ({ template: '<keel-story-drop-many />' }),
  play: async ({ canvasElement }) => {
    canvasElement.querySelector('button')?.click();
    const text = russianCount().replace('{count}', '1');
    await waitFor(() => expect(document.querySelector('phx-confirm')?.textContent).toContain(text));
    const labels = [...document.querySelectorAll<HTMLElement>('phx-confirm *')].filter(
      (node) => node.childElementCount === 0 && node.textContent?.trim() === text,
    );
    await expect(labels.length).toBeGreaterThan(0);
    for (const label of labels) {
      await expect(label.scrollWidth).toBeLessThanOrEqual(label.clientWidth);
    }
  },
};

export const ConfirmByCount: Story = {
  decorators: [
    moduleMetadata({ imports: [DropManyStoryComponent] }),
    withKeel({
      boot: KEEL_BOOT.one,
      calls: { 'demo.database.drop': okEnvelope({}) },
      messages: { demo: { database: { action: { drop: 'Drop database' } } } },
    }),
  ],
  render: () => ({ template: '<keel-story-drop-many />' }),
  play: async ({ canvasElement }) => {
    canvasElement.querySelector('button')?.click();
    await waitFor(() => expect(document.querySelector('phx-confirm input')).not.toBeNull());
  },
};

export const ConfirmWithOption: Story = {
  render: () => ({ template: '<keel-story-turn-off />' }),
  decorators: [
    withKeel({
      calls: {
        'keel.component.preview': okEnvelope(STOPPING),
        'keel.component.off': okEnvelope({ ids: ['hosting.ftp'], changed: true }),
      },
      messages: { keel: { component: { action: { off: 'Turn off' } } } },
    }),
  ],
  play: async ({ canvasElement }) => {
    canvasElement.querySelector('button')?.click();
    await waitFor(() => expect(document.querySelector('phx-confirm')).not.toBeNull());
    const dialog = document.querySelector('phx-confirm') as HTMLElement;
    await expect(dialog.querySelector('phx-banner')).toHaveTextContent(/vsftpd stops now/);
    await expect(dialog.querySelector('phx-checkbox')).toHaveTextContent(/keep signing in/);
    await userEvent.click(dialog.querySelector('phx-checkbox input') as HTMLInputElement);
    await waitFor(() => expect(dialog.querySelector('phx-banner')).toBeNull());
    await expect(dialog.querySelectorAll('.item')).toHaveLength(1);
  },
};
