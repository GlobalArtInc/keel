import { BreakpointObserver } from '@angular/cdk/layout';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_BOOT, withKeel } from '@globalart/keel/testing';
import { applicationConfig, moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { of } from 'rxjs';
import { expect, userEvent, waitFor } from 'storybook/test';
import { KeelListComponent } from './list.component';

const FUNC = 'demo.employee.list';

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
    title: 'demo.employee.list.title',
    columns: [
      { key: 'contact', type: 'text', primary: true },
      { key: 'state', type: 'status', map: { working: 'success', holiday: 'warning' } },
      { key: 'account', type: 'text', sortable: true },
      { key: 'signed', type: 'datetime' },
      { key: 'archived', type: 'datetime' },
      { key: 'desk', type: 'number' },
      { key: 'token', type: 'text' },
      { key: 'reason', type: 'text' },
    ],
  },
};

const KEYS = 'demo.key.list';

const KEY_DESCRIPTOR: Descriptor = {
  ...DESCRIPTOR,
  name: KEYS,
  ui: {
    title: 'demo.key.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'state', type: 'status', map: { closed: 'danger' } },
      { key: 'health', type: 'status', map: { behind: 'warning' } },
      { key: 'value', type: 'text' },
    ],
    actions: [
      {
        id: 'delete',
        role: 'delete',
        function: 'demo.key.delete',
        confirm: { destructive: true },
      },
    ],
  },
};

const SITES = 'demo.site.list';

const SITE_DESCRIPTOR: Descriptor = {
  ...DESCRIPTOR,
  name: SITES,
  ui: {
    title: 'demo.site.list.title',
    columns: [
      {
        key: 'name',
        type: 'link',
        primary: true,
        to: { screen: 'demo.site.get', params: { id: '$id' } },
      },
      { key: 'aliases', type: 'tags' },
    ],
  },
};

const SHOPS = 'demo.shop.list';

const SHOP_DESCRIPTOR: Descriptor = {
  ...DESCRIPTOR,
  name: SHOPS,
  ui: {
    title: 'demo.shop.list.title',
    columns: [
      {
        key: 'name',
        type: 'link',
        primary: true,
        to: { screen: 'demo.shop.get', params: { id: '$id' } },
      },
      { key: 'state', type: 'status', map: { behind: 'warning' }, beside: true },
      { key: 'note', type: 'text', under: true },
    ],
  },
};

const DKIM = `p=${'MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA'.repeat(9)}`;

const ADDRESS = 'https://shop.example.com/catalogue/spring-sales';

const KEY_ROWS = [
  {
    id: 'd1',
    name: 'Renew the certificates of the site',
    state: 'closed',
    health: 'behind',
    value: DKIM,
  },
  {
    id: 'd2',
    name: 'ci@build-02.example.test',
    state: 'closed',
    health: null,
    value: null,
  },
  {
    id: 'd3',
    name: ADDRESS,
    state: 'closed',
    health: null,
    value: null,
  },
];

const KEY_ANSWER: Envelope = {
  ok: true,
  data: { data: KEY_ROWS, total: KEY_ROWS.length, totals: null },
  meta: { requestId: 'r' },
};

const SITE_ROWS = [
  { id: 's1', name: ADDRESS, aliases: ['shop.example.com'] },
  { id: 's2', name: 'https://blog.example.com', aliases: [] },
];

const SITE_ANSWER: Envelope = {
  ok: true,
  data: { data: SITE_ROWS, total: SITE_ROWS.length, totals: null },
  meta: { requestId: 'r' },
};

const SHOP_ROWS = [
  { id: 'h1', name: 'spring-sales.shop.example.com', state: 'behind', note: 'Opened in May' },
  { id: 'h2', name: 'blog.example.com', state: null, note: null },
];

const SHOP_ANSWER: Envelope = {
  ok: true,
  data: { data: SHOP_ROWS, total: SHOP_ROWS.length, totals: null },
  meta: { requestId: 'r' },
};

const NARROW = applicationConfig({
  providers: [
    {
      provide: BreakpointObserver,
      useValue: {
        observe: () => of({ matches: true, breakpoints: {} }),
        isMatched: () => true,
      },
    },
  ],
});

const MESSAGES = {
  demo: {
    key: {
      list: { title: 'Dev keys' },
      column: { name: 'Name', state: 'Status', health: 'Copies', value: 'Value' },
      state: { closed: 'Не принимает новые ключи' },
      health: { behind: 'Не отдаёт копии заметок сайтам этой команды вовремя' },
    },
    site: {
      list: { title: 'Sites' },
      column: { name: 'Name', aliases: 'Aliases' },
    },
    shop: {
      list: { title: 'Shops' },
      column: { name: 'Name', state: 'Status', note: 'Note' },
      state: { behind: 'Behind the warehouse' },
    },
    employee: {
      list: { title: 'Employees' },
      column: {
        contact: 'Contact',
        state: 'State',
        account: 'Account',
        signed: 'Signed up',
        archived: 'Archived',
        desk: 'Desk',
        token: 'Key ID',
        reason: 'Reason',
      },
      state: { working: 'At office', holiday: 'Holiday' },
    },
  },
};

const ROWS = [
  {
    id: 'a1',
    contact: 'jo.smith@example.com',
    state: 'working',
    account: 'reseller',
    signed: '2026-12-25T10:54:00.000Z',
    archived: null,
    desk: null,
    token: 'SHA256:uNiVztksCsDhcc0u9e8BujQX',
    reason: 'Kept for the weekly export of the sales team until the migration is finished',
  },
  {
    id: 'a2',
    contact: 'ann.baker',
    state: 'holiday',
    account: '',
    signed: '2026-12-25T10:54:00.000Z',
    archived: '2026-12-25T11:54:00.000Z',
    desk: 120,
    token: 'SHA256:x9Qd1',
    reason: null,
  },
  {
    id: 'a3',
    contact: 'bob.turner',
    state: null,
    account: 'a1',
    signed: null,
    archived: null,
    desk: 200,
    token: null,
    reason: '',
  },
];

const ANSWER: Envelope = {
  ok: true,
  data: { data: ROWS, total: ROWS.length, totals: null },
  meta: { requestId: 'r' },
};

const NO_PREF: Envelope = { ok: true, data: { value: null }, meta: { requestId: 'r' } };

const meta: Meta = {
  title: 'Renderer/Cells',
  decorators: [
    moduleMetadata({ imports: [KeelListComponent] }),
    withKeel({
      boot: KEEL_BOOT.one,
      messages: MESSAGES,
      calls: {
        [FUNC]: ANSWER,
        [KEYS]: KEY_ANSWER,
        [SITES]: SITE_ANSWER,
        [SHOPS]: SHOP_ANSWER,
        'settings.pref.get': NO_PREF,
      },
    }),
  ],
  parameters: { layout: 'padded' },
};

export default meta;
type Story = StoryObj;

export const EmptyAndLong: Story = {
  name: 'Empty cells, addresses and the state on a card',
  render: () => ({
    props: { descriptor: DESCRIPTOR },
    template: '<keel-list [descriptor]="descriptor" />',
  }),
  play: async ({ canvasElement }) => {
    await waitFor(() =>
      expect(dashedColumns(canvasElement)).toEqual([
        'archived',
        'desk',
        'account',
        'reason',
        'state',
        'signed',
        'archived',
        'token',
        'reason',
      ]),
    );
  },
};

const narrowOf =
  (descriptor: Descriptor, width = 390) =>
  () => ({
    props: { descriptor },
    template: `<div style="max-width: ${width}px"><keel-list [descriptor]="descriptor" /></div>`,
  });

export const CardWithALongState: Story = {
  name: 'A narrow card shows its name whole and the state under it',
  decorators: [NARROW],
  render: narrowOf(KEY_DESCRIPTOR),
  play: async ({ canvasElement }) => {
    await waitFor(() =>
      expect(canvasElement.querySelectorAll('.card__head .card-state')).toHaveLength(3),
    );
    for (const card of canvasElement.querySelectorAll('.cards__body .card')) {
      const name = card.querySelector<HTMLElement>('.card__primary');
      const state = card.querySelector<HTMLElement>('.card-state');
      if (name === null || state === null) {
        throw new Error('a card without a name or a state');
      }
      await expectWhole(card.querySelectorAll('.card__primary .word'));
      await expectWhole([state]);
      await expect(state.getBoundingClientRect().top).toBeGreaterThanOrEqual(
        name.getBoundingClientRect().bottom - 1,
      );
      await expect(state.getBoundingClientRect().right).toBeLessThanOrEqual(
        card.getBoundingClientRect().right,
      );
    }
    const address = [...canvasElement.querySelectorAll('.card__primary .word')].find(
      (word) => word.textContent === ADDRESS,
    );
    if (address === undefined) {
      throw new Error('a card without the address');
    }
    await expectBroken(address);
  },
};

export const OpenCardWithLongValues: Story = {
  name: 'An open narrow card shows its values whole',
  decorators: [NARROW],
  render: narrowOf(KEY_DESCRIPTOR),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('.card__chevron')).toHaveLength(3));
    for (const chevron of canvasElement.querySelectorAll<HTMLElement>('.card__chevron')) {
      await userEvent.click(chevron);
    }
    await waitFor(() =>
      expect(canvasElement.querySelectorAll('.card_open .card__content')).toHaveLength(3),
    );
    const states = canvasElement.querySelectorAll('.card_open .card-state');
    await expect(states).toHaveLength(3);
    for (const state of states) {
      await expect(state).not.toBeVisible();
    }
    const words = canvasElement.querySelectorAll('.card_open .word');
    await expect([...words].map((word) => word.textContent)).toContain(DKIM);
    await expectWhole(words);
    await expectWhole(canvasElement.querySelectorAll('.card_open .card__content .value'));
    for (const block of canvasElement.querySelectorAll('.card_open .wrapped')) {
      await expect(block.scrollHeight).toBeLessThanOrEqual(block.clientHeight + 1);
    }
  },
};

export const CardWithALongLinkedName: Story = {
  name: 'A narrow card shows a long linked name whole',
  decorators: [NARROW],
  render: narrowOf(SITE_DESCRIPTOR, 320),
  play: async ({ canvasElement }) => {
    const link = await waitFor(() => {
      const found = [...canvasElement.querySelectorAll('.card__primary a.link')].find(
        (node) => node.textContent?.trim() === ADDRESS,
      );
      if (found === undefined) {
        throw new Error('the linked name is not there yet');
      }
      return found;
    });
    await expectWhole([link]);
    await expectBroken(link);
  },
};

export const CardWithAWrappedTag: Story = {
  name: 'A narrow card keeps a wrapped tag apart from its lines and a lone link tall',
  decorators: [NARROW],
  render: narrowOf(SHOP_DESCRIPTOR, 320),
  play: async ({ canvasElement }) => {
    const links = await waitFor(() => {
      const found = canvasElement.querySelectorAll('.card__primary a.link');
      expect(found).toHaveLength(2);
      return found;
    });
    const [name, tag, under] = ['.dressed__name', '.beside', '.under'].map((selector) => {
      const found = canvasElement.querySelector(`.card__primary ${selector}`);
      if (found === null) {
        throw new Error(`a card without ${selector}`);
      }
      return found.getBoundingClientRect();
    });
    await expect(Math.round(tag.top - name.bottom)).toBe(4);
    await expect(Math.round(under.top - tag.bottom)).toBe(4);
    await expect(links[1].getBoundingClientRect().height).toBeGreaterThanOrEqual(30);
  },
};

export const OpenCardWithoutTags: Story = {
  name: 'An open narrow card shows a dash for no tags',
  decorators: [NARROW],
  render: narrowOf(SITE_DESCRIPTOR),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('.card__chevron')).toHaveLength(2));
    for (const chevron of canvasElement.querySelectorAll<HTMLElement>('.card__chevron')) {
      await userEvent.click(chevron);
    }
    await waitFor(() =>
      expect(canvasElement.querySelectorAll('.card_open .card__content .value')).toHaveLength(2),
    );
    await expect(
      [...canvasElement.querySelectorAll('.card_open .card__content .value')].map(
        (value) => getComputedStyle(value, '::before').content === '"—"',
      ),
    ).toEqual([false, true]);
  },
};

export const LongKeyInACell: Story = {
  name: 'A key longer than its cell breaks between its characters',
  render: () => ({
    props: { descriptor: KEY_DESCRIPTOR },
    template: '<keel-list [descriptor]="descriptor" />',
  }),
  play: async ({ canvasElement }) => {
    const key = await waitFor(() => {
      const found = canvasElement.querySelector<HTMLElement>('.body .row .word_long');
      if (found === null) {
        throw new Error('the key is not there yet');
      }
      return found;
    });
    const cell = key.closest<HTMLElement>('.wrapped');
    if (cell === null) {
      throw new Error('a key outside a wrapped cell');
    }
    const lines = [...key.getClientRects()];
    await expect(lines.length).toBeGreaterThan(1);
    for (const line of lines) {
      await expect(line.right).toBeLessThanOrEqual(cell.getBoundingClientRect().right + 1);
    }
  },
};

async function expectWhole(nodes: Iterable<Element>): Promise<void> {
  const found = [...nodes];
  await expect(found.length).toBeGreaterThan(0);
  for (const node of found) {
    await expect(node.scrollWidth).toBeLessThanOrEqual(node.clientWidth);
  }
}

async function expectBroken(node: Node): Promise<void> {
  const text = document.createRange();
  text.selectNodeContents(node);
  await expect(text.getClientRects().length).toBeGreaterThan(1);
}

function dashedColumns(canvas: HTMLElement): string[] {
  return [...canvas.querySelectorAll('.body .row [data-column]')]
    .filter((cell) =>
      [...cell.querySelectorAll('*')].some(
        (node) => getComputedStyle(node, '::before').content === '"—"',
      ),
    )
    .map((cell) => cell.getAttribute('data-column') ?? '');
}
