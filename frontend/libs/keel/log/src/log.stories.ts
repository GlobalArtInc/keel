import { withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { Observable, Subject } from 'rxjs';
import { expect, userEvent, waitFor, within } from 'storybook/test';
import en from '../../../../../crates/kernel/i18n/en.json';
import { KeelLogComponent } from './log.component';
import type { KeelLogLine, KeelLogState } from './log.types';

type End = 'open' | 'complete' | 'error';

const SAMPLE: [string, KeelLogLine['level'], string][] = [
  ['38:40', 'info', 'POST /v1/orders 201 79 ms order=48212'],
  ['38:46', 'info', 'GET /v1/products 200 12 ms'],
  ['38:51', 'info', 'GET /healthz 200 1 ms'],
  ['38:59', 'warn', 'slow query 1090 ms: select * from orders where status = $1'],
  ['39:08', 'info', 'POST /v1/cart 200 23 ms'],
  ['39:15', 'info', 'GET /v1/orders/48199 200 11 ms'],
  ['39:21', 'info', 'GET /healthz 200 1 ms'],
  ['39:27', 'info', 'cache: 212 keys refreshed'],
  ['39:33', 'info', 'GET /v1/products?page=2 200 17 ms'],
  ['39:40', 'warn', 'retry 1 of 3: payment service, request=7f31c2'],
  ['39:41', 'info', 'retry 2 of 3: payment service, request=7f31c2'],
  [
    '39:44',
    'error',
    'POST /v1/orders 502 3004 ms: payment service did not answer in 3 s, request=7f31c2',
  ],
  ['39:51', 'info', 'GET /healthz 200 1 ms'],
  ['39:58', 'info', 'GET /v1/orders/48207 200 9 ms'],
  ['40:02', 'warn', 'slow query 1240 ms: select * from orders where status = $1'],
  ['40:09', 'info', 'POST /v1/orders 201 86 ms order=48213'],
  ['40:11', 'info', 'GET /v1/products 200 14 ms'],
];

const LINES: KeelLogLine[] = SAMPLE.map(([time, level, text]) => ({
  time: `2026-12-25T17:${time}Z`,
  level,
  text,
}));

const SOURCES = ['shop-web', 'shop-api', 'shop-db', 'shop-cache'];

function feed(lines: KeelLogLine[], end: End = 'open'): Observable<readonly KeelLogLine[]> {
  return new Observable((subscriber) => {
    if (lines.length > 0) {
      subscriber.next(lines);
    }
    if (end === 'complete') {
      subscriber.complete();
    } else if (end === 'error') {
      subscriber.error(new Error('the connection was lost'));
    }
  });
}

function story(lines: Observable<unknown>, state: KeelLogState = 'live') {
  return () => ({
    props: { lines, state },
    template: `<keel-log
      [lines]="lines"
      [state]="state"
      [height]="440"
      [initialPeriod]="{ kind: 'quarter' }"
    >
      app-1 keeps the last 50 MiB of this log.
    </keel-log>`,
  });
}

const meta: Meta = {
  title: 'Widgets/Log',
  decorators: [moduleMetadata({ imports: [KeelLogComponent] }), withKeel({ messages: en })],
};

export default meta;
type Story = StoryObj;

export const Live: Story = { render: story(feed(LINES)) };

export const Searching: Story = {
  render: story(feed(LINES)),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.type(await canvas.findByRole('searchbox'), 'orders');
    await waitFor(() =>
      expect(canvasElement.querySelector('[data-found]')).toHaveTextContent('Found: 7 lines'),
    );
  },
};

export const OnlyMatches: Story = {
  render: story(feed(LINES)),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.type(await canvas.findByRole('searchbox'), 'orders');
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Only matching lines' }));
    await userEvent.click(canvas.getByRole('button', { name: 'Next match' }));
  },
};

export const Sources: Story = {
  render: story(
    feed(LINES.map((line, index) => ({ ...line, source: SOURCES[index % SOURCES.length] }))),
  ),
};

export const Paused: Story = {
  render: () => {
    const lines = new Subject<readonly KeelLogLine[]>();
    return {
      props: { lines, more: () => lines.next(LINES.slice(0, 3)) },
      template: `<keel-log [lines]="lines" [height]="440" />
        <button type="button" (click)="more()">Send three more lines</button>`,
    };
  },
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    const send = await canvas.findByRole('button', { name: 'Send three more lines' });
    await userEvent.click(send);
    await waitFor(() => expect(canvas.getByText(/orders 201 79 ms/)).toBeVisible());
    await userEvent.click(canvas.getByRole('button', { name: 'Pause' }));
    await userEvent.click(send);
    await canvas.findByText('New lines: 3');
  },
};

export const Ended: Story = { render: story(feed(LINES.slice(0, 5), 'complete')) };

export const Broken: Story = { render: story(feed(LINES.slice(0, 5), 'error')) };

export const Reconnecting: Story = { render: story(feed(LINES.slice(0, 5)), 'waiting') };

export const Empty: Story = { render: story(feed([], 'complete')) };

export const Waiting: Story = { name: 'Live without lines', render: story(feed([])) };

export const Full: Story = {
  render: story(
    feed(Array.from({ length: 10_250 }, (_, index) => ({ text: `worker: job ${index + 1} done` }))),
  ),
};

export const Flood: Story = {
  name: 'Five thousand lines a second',
  render: story(
    new Observable<readonly KeelLogLine[]>((subscriber) => {
      let sent = 0;
      const timer = setInterval(() => {
        subscriber.next(
          Array.from({ length: 100 }, () => {
            sent += 1;
            return { time: new Date(), level: 'info' as const, text: `request ${sent} served` };
          }),
        );
        if (sent >= 50_000) {
          clearInterval(timer);
        }
      }, 20);
      return () => clearInterval(timer);
    }),
  ),
};

export const CustomPeriod: Story = {
  render: () => ({
    props: { lines: feed(LINES.slice(0, 5)) },
    template: `<keel-log [lines]="lines" [height]="440" [initialPeriod]="{ kind: 'custom', from: '', to: null }" />`,
  }),
};

export const Narrow: Story = {
  ...Searching,
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
};
