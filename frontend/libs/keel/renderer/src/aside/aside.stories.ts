import { Component, computed, inject, input } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute } from '@angular/router';
import type { Descriptor, Messages } from '@globalart/keel/meta';
import { okEnvelope, pageEnvelope, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, fireEvent, userEvent, waitFor, within } from 'storybook/test';
import { KeelListComponent } from '../list/list.component';
import { AT_PARAM, SELECTED_PARAM } from '../master-detail/selection';
import { KeelScreenComponent } from '../screen';
import { KeelAsideComponent } from './aside.component';
import { ASIDE_STORAGE_PREFIX } from './width';

const FUNCTIONS = [
  'note.edit',
  'note.create',
  'note.delete',
  'dns.zone.create',
  'dns.zone.edit',
  'dns.zone.delete',
  'account.suspend',
  'account.resume',
  'user.create',
  'user.edit',
  'setting.set',
  'role.edit',
  'apikey.create',
  'module.enable',
];

const CALL = {
  id: '01J8A000000000000000000C14',
  at: '2026-09-14T09:30:00.000Z',
  requestId: 'req-7f3a2c1b',
  function: 'dns.zone.edit',
  module: 'dns',
  principalId: '01J8A0000000000000000000B1',
  principalLogin: 'root',
  via: 'http',
  ip: '203.0.113.7',
  status: 'committed',
  elapsedMs: 18,
};

const ROWS = FUNCTIONS.map((func, index) => ({
  ...CALL,
  id: `01J8A000000000000000000C${index + 10}`,
  at: new Date(Date.UTC(2026, 8, 14, 9, 30 - index)).toISOString(),
  requestId: `req-${(index + 1).toString(16).padStart(8, '0')}`,
  function: func,
  module: func.split('.')[0],
  status: index % 5 === 3 ? 'failed' : 'committed',
}));

const LIST: Descriptor = {
  keel: 1,
  name: 'audit.list',
  module: 'audit',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  params: { type: 'object' },
  result: { type: 'object' },
  ui: {
    title: 'audit.list.title',
    columns: [
      {
        key: 'function',
        type: 'link',
        to: { screen: 'audit.get', params: { id: '$id' } },
        primary: true,
      },
      { key: 'principalLogin', type: 'text' },
      { key: 'status', type: 'status', map: { committed: 'success', failed: 'danger' } },
      { key: 'ip', type: 'text' },
      { key: 'requestId', type: 'text' },
      { key: 'at', type: 'datetime' },
    ],
    detail: { screen: 'audit.get', params: { id: '$id' } },
  },
};

const MESSAGES: Messages = {
  keel: {
    aside: {
      region: 'Details',
      opened: 'Opened: {name}',
      close: 'Close',
      previous: 'Previous row',
      next: 'Next row',
      back: 'Back',
      widen: 'Full width',
      narrow: 'Usual width',
      open_tab: 'Open in a tab',
      resize: 'Panel width',
    },
  },
};

@Component({
  selector: 'keel-story-aside',
  imports: [KeelAsideComponent, KeelListComponent, KeelScreenComponent],
  template: `
    <div class="area" [style.width]="area()">
      <keel-aside
        [descriptor]="list"
        [params]="{}"
        [selected]="selected()"
        [at]="at()"
        [screen]="beside"
      >
        <keel-list [descriptor]="list" [params]="{}" />
      </keel-aside>
    </div>
    <ng-template #beside let-target>
      <keel-screen [func]="target.screen" [params]="target.params" beside />
    </ng-template>
  `,
  styles: `
    .area {
      height: 100vh;
      overflow: auto;
    }
  `,
})
class BesideComponent {
  readonly area = input('max(1200px, 100%)');

  protected readonly list = LIST;
  private readonly query = toSignal(inject(ActivatedRoute).queryParamMap, { requireSync: true });
  protected readonly selected = computed(() => this.query().get(SELECTED_PARAM));
  protected readonly at = computed(() => this.query().get(AT_PARAM));
}

function forgetWidth(): void {
  for (const key of Object.keys(localStorage)) {
    if (key.startsWith(ASIDE_STORAGE_PREFIX)) {
      localStorage.removeItem(key);
    }
  }
}

async function openRow(canvasElement: HTMLElement): Promise<HTMLElement> {
  await userEvent.click(await within(canvasElement).findByText('dns.zone.edit'));
  const panel = await waitFor(() => {
    const found = canvasElement.querySelector<HTMLElement>('.layer > .panel');
    if (found === null) {
      throw new Error('the panel is not there yet');
    }
    return found;
  });
  await expect(await within(panel).findByText('req-7f3a2c1b')).toBeInTheDocument();
  return panel;
}

const meta: Meta = {
  title: 'Renderer/Aside',
  decorators: [
    moduleMetadata({ imports: [BesideComponent] }),
    withKeel({
      calls: { 'audit.list': pageEnvelope(ROWS), 'audit.get': okEnvelope(CALL) },
      messages: MESSAGES,
    }),
  ],
  parameters: { layout: 'fullscreen' },
  beforeEach: () => {
    forgetWidth();
    return forgetWidth;
  },
  render: () => ({ template: '<keel-story-aside />' }),
};

export default meta;
type Story = StoryObj;

export const BesideAList: Story = {
  name: 'Beside a list',
  play: async ({ canvasElement }) => {
    const panel = within(await openRow(canvasElement));
    await expect(panel.getByRole('button', { name: 'Previous row' })).toBeEnabled();
    await expect(panel.getByRole('button', { name: 'Next row' })).toBeEnabled();
    await expect(panel.getByRole('separator', { name: 'Panel width' })).toBeInTheDocument();
    await expect(canvasElement.querySelector('.under [aria-current="true"]')).not.toBeNull();
  },
};

export const FullWidth: Story = {
  name: 'Full width',
  play: async ({ canvasElement }) => {
    const panel = within(await openRow(canvasElement));
    await userEvent.click(panel.getByRole('button', { name: 'Full width' }));
    await expect(panel.getByRole('button', { name: 'Usual width' })).toBeInTheDocument();
    await expect(panel.queryByRole('separator', { name: 'Panel width' })).toBeNull();
  },
};

export const Narrow: Story = {
  name: 'Narrow, 900 px',
  render: () => ({ template: '<keel-story-aside area="900px" />' }),
  play: async ({ canvasElement }) => {
    const panel = within(await openRow(canvasElement));
    await expect(panel.queryByRole('button', { name: 'Full width' })).toBeNull();
    await expect(panel.queryByRole('separator', { name: 'Panel width' })).toBeNull();
  },
};

export const EdgeMoved: Story = {
  name: 'Edge moved',
  play: async ({ canvasElement }) => {
    const panel = within(await openRow(canvasElement));
    const edge = panel.getByRole('separator', { name: 'Panel width' });
    const before = Number(edge.getAttribute('aria-valuenow'));
    edge.focus();
    await userEvent.keyboard('{ArrowLeft}{ArrowLeft}{ArrowLeft}');
    await waitFor(() => expect(Number(edge.getAttribute('aria-valuenow'))).toBe(before + 96));
    await expect(getComputedStyle(edge, '::before').width).toBe('4px');
    edge.blur();
    await expect(getComputedStyle(edge, '::before').width).toBe('2px');
    edge.setPointerCapture = () => undefined;
    const box = edge.getBoundingClientRect();
    const clientX = box.x + box.width / 2;
    fireEvent.pointerDown(edge, { button: 0, clientX });
    fireEvent.pointerUp(edge, { button: 0, clientX });
    await expect(getComputedStyle(edge, '::before').width).toBe('2px');
    await userEvent.keyboard('{ArrowLeft}');
    await expect(getComputedStyle(edge, '::before').width).toBe('4px');
  },
};
