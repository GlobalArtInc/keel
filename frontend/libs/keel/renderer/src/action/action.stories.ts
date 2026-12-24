import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import type { Descriptor } from '@globalart/keel/meta';
import { KEEL_BOOT, okEnvelope, withKeel } from '@globalart/keel/testing';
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

const meta: Meta = {
  title: 'Renderer/Action',
  decorators: [moduleMetadata({ imports: [DropStoryComponent] })],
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
