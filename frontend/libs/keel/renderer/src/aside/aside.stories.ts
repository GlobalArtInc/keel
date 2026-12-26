import { Component, DestroyRef, computed, inject, type OnInit } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute } from '@angular/router';
import type { Descriptor, Messages } from '@globalart/keel/meta';
import { okEnvelope, withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, within } from 'storybook/test';
import { AT_PARAM, SELECTED_PARAM } from '../master-detail/selection';
import type { ScreenTarget } from '../navigation';
import { KeelScreenComponent } from '../screen';
import { KeelAside } from './aside';
import { KeelAsideComponent } from './aside.component';

const ROWS = [
  { id: '01J8A0000000000000000000C1', name: 'First call' },
  { id: '01J8A0000000000000000000C2', name: 'Second call' },
];

const LIST: Descriptor = {
  keel: 1,
  name: 'audit.list',
  module: 'audit',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  params: { type: 'object' },
  result: { type: 'object' },
  ui: { title: 'audit.list.title', detail: { screen: 'audit.get', params: { id: '$id' } } },
};

const CALL = {
  id: ROWS[0].id,
  at: '2026-09-14T09:30:00.000Z',
  requestId: 'req-7f3a2c1b',
  function: 'note.edit',
  module: 'note',
  principalId: '01J8A0000000000000000000B1',
  principalLogin: 'root',
  via: 'http',
  ip: '203.0.113.7',
  status: 'committed',
  elapsedMs: 18,
};

const MESSAGES: Messages = {
  keel: {
    aside: {
      region: 'Object',
      close: 'Close',
      previous: 'Previous row',
      next: 'Next row',
      back: 'Back',
      widen: 'Full width',
      narrow: 'Beside the list',
      open_tab: 'Open in a tab',
    },
  },
};

function targetOf(id: string): ScreenTarget {
  return { screen: 'audit.get', params: { id } };
}

@Component({
  selector: 'keel-story-rows',
  template: `
    <ul>
      @for (row of rows; track row.id) {
        <li>
          <button
            type="button"
            [attr.aria-current]="aside.row() === row.id ? 'true' : null"
            (click)="open(row.id)"
          >
            {{ row.name }}
          </button>
        </li>
      }
    </ul>
  `,
})
class RowsComponent implements OnInit {
  protected readonly aside = inject(KeelAside);
  protected readonly rows = ROWS;
  private readonly destroyRef = inject(DestroyRef);

  ngOnInit(): void {
    const ids = ROWS.map((row) => row.id);
    this.destroyRef.onDestroy(
      this.aside.attach({
        beside: (row, step) => Promise.resolve(ids[ids.indexOf(row) + step] ?? null),
        has: (row, step) => ids[ids.indexOf(row) + step] !== undefined,
        target: targetOf,
        focus: () => undefined,
      }),
    );
  }

  protected open(id: string): void {
    void this.aside.open(id, targetOf(id));
  }
}

@Component({
  selector: 'keel-story-aside',
  imports: [KeelAsideComponent, KeelScreenComponent, RowsComponent],
  template: `
    <keel-aside
      [descriptor]="list"
      [params]="{}"
      [selected]="selected()"
      [at]="at()"
      [screen]="beside"
    >
      <keel-story-rows />
    </keel-aside>
    <ng-template #beside let-target>
      <keel-screen [func]="target.screen" [params]="target.params" beside />
    </ng-template>
  `,
})
class BesideComponent {
  protected readonly list = LIST;
  private readonly query = toSignal(inject(ActivatedRoute).queryParamMap, { requireSync: true });
  protected readonly selected = computed(() => this.query().get(SELECTED_PARAM));
  protected readonly at = computed(() => this.query().get(AT_PARAM));
}

const meta: Meta = {
  title: 'Renderer/Aside',
  decorators: [
    moduleMetadata({ imports: [BesideComponent] }),
    withKeel({ calls: { 'audit.get': okEnvelope(CALL) }, messages: MESSAGES }),
  ],
  parameters: { layout: 'padded' },
  render: () => ({ template: '<keel-story-aside />' }),
};

export default meta;
type Story = StoryObj;

export const BesideAList: Story = {
  name: 'Beside a list',
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.click(canvas.getByRole('button', { name: 'First call' }));
    const panel = await canvas.findByRole('region', { name: 'Object' });
    await expect(await within(panel).findByText('req-7f3a2c1b')).toBeInTheDocument();
    await expect(within(panel).getByRole('button', { name: 'Previous row' })).toBeDisabled();
    await expect(within(panel).getByRole('button', { name: 'Next row' })).toBeEnabled();
  },
};
