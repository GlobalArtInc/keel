import { withKeel } from '@globalart/keel/testing';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, userEvent, within } from 'storybook/test';
import en from '../../../../../crates/kernel/i18n/en.json';
import { KeelDiffComponent } from './diff.component';

const BEFORE = `name: shop
services:
  web:
    image: nginx:1.29.2
    restart: unless-stopped
    mem_limit: 256m
    depends_on: [api]
    volumes:
      - ./nginx.conf:/etc/nginx/nginx.conf:ro
  api:
    image: registry.example.com/shop/api:2.14.0
    restart: unless-stopped
    mem_limit: 1g
    cpus: 2
    environment:
      DB_HOST: db
      PUBLIC_URL: \${PUBLIC_URL}
      DB_PASSWORD: \${DB_PASSWORD}
      PAYMENT_KEY: \${PAYMENT_KEY}
    volumes:
      - shop-uploads:/app/uploads
  cache:
    image: redis:8.4
    restart: unless-stopped
    mem_limit: 256m
  db:
    image: postgres:17.6
    restart: unless-stopped
    mem_limit: 2g # the dataset grows
    environment:
      POSTGRES_PASSWORD: \${DB_PASSWORD}
    volumes:
      - shop-db-data:/var/lib/postgresql/data
volumes:
  shop-uploads:
  shop-db-data:
`;

const AFTER = BEFORE.replace('nginx:1.29.2', 'nginx:1.29.4').replace(
  'restart: unless-stopped\n    mem_limit: 256m\n  db:',
  'restart: unless-stopped\n    mem_limit: 384m\n  db:',
);

const REFUSED = AFTER.replace('image: registry.example.com/shop/api:2.14.0', 'build: ./api');

const MARKS = [{ line: 11, tone: 'danger', text: 'Keel does not support build.' }];

function story(props: Record<string, unknown>) {
  return () => ({
    props: { before: BEFORE, after: AFTER, mode: 'whole', marks: [], ...props },
    template: `<keel-diff [before]="before" [after]="after" [mode]="mode" [marks]="marks" />`,
  });
}

const meta: Meta = {
  title: 'Widgets/Diff',
  decorators: [moduleMetadata({ imports: [KeelDiffComponent] }), withKeel({ messages: en })],
};

export default meta;
type Story = StoryObj;

export const WholeFile: Story = { render: story({}) };

export const OnlyChanges: Story = {
  render: story({}),
  play: async ({ canvasElement }) => {
    const canvas = within(canvasElement);
    await userEvent.click(await canvas.findByRole('radio', { name: 'Only changes' }));
    await expect(canvas.getAllByText(/Unchanged lines hidden/).length).toBeGreaterThan(0);
  },
};

export const Marked: Story = { render: story({ before: REFUSED, after: REFUSED, marks: MARKS }) };

export const NoChanges: Story = { render: story({ before: AFTER, mode: 'changes' }) };

export const TooLarge: Story = {
  render: story({ after: `${AFTER}${'# padding\n'.repeat(30_000)}` }),
  parameters: { a11y: { disable: true } },
};

export const Narrow: Story = {
  ...WholeFile,
  globals: { viewport: { value: 'phone' } },
  parameters: {
    viewport: {
      options: { phone: { name: 'Phone', styles: { width: '390px', height: '844px' } } },
    },
  },
};
