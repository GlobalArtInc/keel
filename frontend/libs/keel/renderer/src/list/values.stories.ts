import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_BOOT, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, waitFor } from 'storybook/test';
import { KeelListComponent } from './list.component';

const FUNC = 'demo.database.list';

const DESCRIPTOR: Descriptor = {
  keel: 1,
  name: FUNC,
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  key: 'id',
  params: { type: 'object' },
  result: { type: 'object' },
  ui: {
    title: 'demo.database.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'users', type: 'tags' },
      { key: 'size', type: 'bytes', total: 'sum', sortable: true },
    ],
  },
};

const MESSAGES = {
  demo: {
    database: {
      list: { title: 'Databases' },
      column: { name: 'Name', users: 'Users', size: 'Size' },
    },
  },
};

const ROWS = [
  { id: 'd1', name: 'wfs', users: ['wfs'], size: 7788255 },
  { id: 'd2', name: 'temporal_persistence', users: ['temporal', 'readonly'], size: 304087040 },
  { id: 'd3', name: 'gitlabhq_production', users: ['gitlab'], size: 5347738320 },
  { id: 'd4', name: 'shop', users: [], size: 190840832 },
  { id: 'd5', name: 'released', users: ['one', 'two', 'three', 'four', 'five', 'six'], size: null },
];

const ANSWER: Envelope = {
  ok: true,
  data: {
    data: ROWS,
    total: ROWS.length,
    totals: { size: 5850454447 },
    footer: 'Sizes as of 11:00. A database made a moment ago shows its size after the next count.',
  },
  meta: { requestId: 'r' },
};

const NO_PREF: Envelope = { ok: true, data: { value: null }, meta: { requestId: 'r' } };

const meta: Meta = {
  title: 'Renderer/Bytes, tags and a footer',
  decorators: [
    moduleMetadata({ imports: [KeelListComponent] }),
    withKeel({
      boot: KEEL_BOOT.one,
      messages: MESSAGES,
      calls: { [FUNC]: ANSWER, 'settings.pref.get': NO_PREF },
    }),
  ],
  parameters: { layout: 'padded' },
};

export default meta;
type Story = StoryObj;

export const Sizes: Story = {
  name: 'A list with bytes, tags and a footer',
  render: () => ({
    props: { descriptor: DESCRIPTOR },
    template: '<keel-list [descriptor]="descriptor" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('.footer-line')).not.toBeNull());
    await expect(canvasElement.textContent).toContain('Size: 5.4 GiB');
  },
};
