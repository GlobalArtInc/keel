import { withKeel } from '@globalart/keel/testing';
import { PhxLayoutComponent } from '@globalart/phoenix-ui';
import { moduleMetadata, type Meta, type StoryObj } from '@storybook/angular';
import { expect, waitFor } from 'storybook/test';
import en from '../../../../../../crates/kernel/i18n/en.json';
import type { AreaLink, MenuHit } from './area-view';
import { KeelAreasComponent } from './areas.component';
import { KeelMenuHeadComponent } from './menu-head.component';
import { KeelMenuHitsComponent } from './menu-hits.component';
import type { BrandView } from './sidebar';

interface PartsArgs {
  areas: AreaLink[];
  brand: BrandView;
  home: boolean;
  name: string | null;
  query: string;
  hits: MenuHit[];
}

const BRAND: BrandView = {
  name: 'KeelPanel',
  logo: '/brand/logo.svg',
  mark: '/brand/mark.svg',
  initial: 'K',
};

function area(id: string, label: string, over: Partial<AreaLink> = {}): AreaLink {
  return {
    id,
    label,
    icon: null,
    url: `/f/${id}`,
    badge: null,
    current: false,
    shown: false,
    divided: false,
    ...over,
  };
}

const AREAS: AreaLink[] = [
  area('hosting', 'Hosting', { icon: 'globe', current: true, shown: true }),
  area('dns', 'DNS', { icon: 'network' }),
  area('containers', 'Containers', { icon: 'boxes' }),
  area('kube', 'Kubernetes'),
  area('monitor', 'Server', { icon: 'server', divided: true }),
  area('settings', 'Settings', { icon: 'sliders-horizontal' }),
];

function users(part: string, func: string, icon: MenuHit['icon'], place: string): MenuHit {
  return {
    area: part,
    key: func,
    func,
    url: `/f/${func}`,
    icon,
    parts: [{ text: 'Users', match: true }],
    place,
  };
}

const HITS: MenuHit[] = [
  users('hosting', 'hosting.user.list', 'users', 'Hosting'),
  users('hosting', 'hosting.database_user.list', 'database', 'Hosting, Databases'),
  users('settings', 'keel.principal.list', 'key', 'Settings, Access'),
];

const COLUMNS = `
  <div style="display: flex; height: 640px">
    <keel-areas [areas]="areas" [brand]="brand" [home]="home" />
    <div style="width: 200px; padding: 12px 9px 24px 5px">
      <keel-menu-head [name]="name" [brand]="brand" [query]="query" />
      @if (query) {
        <keel-menu-hits style="margin-top: 12px" [hits]="hits" />
      }
    </div>
  </div>
`;

const PHONE = `
  <div style="width: 390px; height: 720px">
    <phx-layout mode="mobile" [sidebarOpen]="true">
      <div phxSidebar style="display: flex; height: 100%">
        <keel-areas [areas]="areas" [brand]="brand" [home]="home" />
        <div
          style="width: 222px; padding: 16px 12px; pointer-events: auto; background: var(--phx-ground)"
        >
          <keel-menu-head [name]="name" [brand]="brand" />
        </div>
      </div>
    </phx-layout>
  </div>
`;

const meta: Meta<PartsArgs> = {
  title: 'Shell/AreasParts',
  decorators: [
    moduleMetadata({
      imports: [
        KeelAreasComponent,
        KeelMenuHeadComponent,
        KeelMenuHitsComponent,
        PhxLayoutComponent,
      ],
    }),
    withKeel({ messages: en }),
  ],
  args: { areas: AREAS, brand: BRAND, home: false, name: 'Hosting', query: '', hits: [] },
  render: (args) => ({ props: args, template: COLUMNS }),
};

export default meta;
type Story = StoryObj<PartsArgs>;

export const AdminStripWithProblems: Story = {
  args: {
    areas: AREAS.map((link) => (link.id === 'monitor' ? { ...link, badge: 2 } : link)),
  },
  play: async ({ canvasElement }) => {
    await waitFor(() =>
      expect(canvasElement.querySelector('a[data-area="monitor"] .count')).toHaveTextContent('2'),
    );
    await expect(canvasElement.querySelector('a[data-area="hosting"]')).toHaveAttribute(
      'aria-current',
      'true',
    );
  },
};

export const Home: Story = {
  args: {
    home: true,
    areas: AREAS.map((link) => ({ ...link, current: false, shown: false })),
  },
};

export const ThreeUsersFound: Story = {
  args: { query: 'users', hits: HITS },
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelectorAll('a.hit mark')).toHaveLength(3));
    await expect(canvasElement.querySelector('phx-sidebar-search')).toHaveClass('expanded');
  },
};

export const Phone: Story = {
  render: (args) => ({ props: args, template: PHONE }),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('keel-areas')).toHaveClass('open'));
    await expect(canvasElement.querySelector('keel-menu-head button.close')).toBeVisible();
  },
};

export const LongAreaName: Story = {
  args: {
    name: 'Infrastructure and monitoring',
    areas: [area('long', 'Infrastructure and monitoring'), ...AREAS],
  },
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector('h2')).not.toBeNull());
    const label = canvasElement.querySelector<HTMLElement>('a[data-area="long"] .label')!;
    await expect(label.scrollWidth).toBeGreaterThan(label.clientWidth);
    await expect(canvasElement.querySelector('h2')).toHaveAttribute(
      'title',
      'Infrastructure and monitoring',
    );
  },
};
