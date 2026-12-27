import { TASK_GET, type TaskDetail } from '@globalart/keel/client';
import {
  ACCOUNT_ID,
  PRINCIPAL_ID,
  okEnvelope,
  pageEnvelope,
  withKeel,
  type KeelDecorator,
} from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, waitFor } from 'storybook/test';
import { KeelScreenComponent } from '../screen';

const KEPT_PREFIX = 'keel.tasks.';
const RUNNING = '01J8A0000000000000000000T1';
const REFUSED = '01J8A0000000000000000000T2';

const NOTES = [
  {
    id: '01J8A0000000000000000000N1',
    accountId: ACCOUNT_ID,
    title: 'Renew the certificates',
    body: '',
    kind: 'memo',
    tags: ['ops'],
    due: null,
    createdAt: '2026-09-14T09:00:00Z',
    updatedAt: '2026-09-14T09:00:00Z',
  },
];

function detail(id: string, patch: Partial<TaskDetail>): TaskDetail {
  return {
    id,
    function: 'note.export',
    class: 'export',
    state: 'running',
    progress: '0',
    done: 0,
    resumable: false,
    createdAt: '2026-09-14T11:00:00Z',
    accountId: ACCOUNT_ID,
    principalId: PRINCIPAL_ID,
    params: {},
    logTail: [],
    ...patch,
  };
}

function answering(id: string, patch: Partial<TaskDetail>): KeelDecorator {
  return withKeel({
    calls: {
      'note.list': pageEnvelope(NOTES),
      'keel.account.options': okEnvelope({ data: [], more: false }),
      'note.export': okEnvelope({ task: { id } }),
      [TASK_GET]: okEnvelope(detail(id, patch)),
    },
  });
}

function forgetKeptTasks(): void {
  for (const key of Object.keys(sessionStorage)) {
    if (key.startsWith(KEPT_PREFIX)) {
      sessionStorage.removeItem(key);
    }
  }
}

async function start(canvasElement: HTMLElement): Promise<void> {
  const button = await waitFor(() => {
    const found = canvasElement.querySelector<HTMLButtonElement>('[data-action="export_task"]');
    expect(found).not.toBeNull();
    return found as HTMLButtonElement;
  });
  await userEvent.click(button);
}

async function told(text: RegExp): Promise<void> {
  await waitFor(() => expect(document.body).toHaveTextContent(text), { timeout: 8000 });
}

const meta: Meta = {
  title: 'Renderer/Tasks',
  decorators: [
    moduleMetadata({ imports: [KeelScreenComponent] }),
    (story) => {
      forgetKeptTasks();
      return story();
    },
  ],
  parameters: { layout: 'padded' },
  render: () => ({ template: '<keel-screen func="note.list" />' }),
};

export default meta;
type Story = StoryObj;

export const Background: Story = {
  name: 'A task goes on in the background',
  decorators: [answering(RUNNING, {})],
  play: async ({ canvasElement }) => {
    await start(canvasElement);
    await told(/Running in the background/);
  },
};

export const Refused: Story = {
  name: 'A task in the background fails',
  decorators: [
    answering(REFUSED, {
      state: 'failed',
      error: {
        code: 'conflict',
        key: 'note.error.limit',
        params: { max: 1000 },
        requestId: 'req-story',
      },
    }),
  ],
  play: async ({ canvasElement }) => {
    await start(canvasElement);
    await told(/An account keeps at most 1000 notes/);
  },
};
