import { okEnvelope, withKeel } from '@globalart/keel/testing';
import type { Envelope } from '@globalart/keel/meta';
import type { Meta, StoryObj } from '@storybook/angular';
import en from '../../../../../products/panel/crates/hosting-apps/i18n/en.json';
import { APP_CATALOG, APP_LIST, HOSTING_CATALOG, SYSTEM_GET, type HostingCatalog } from './apps';
import {
  APP_OFFERS,
  APP_ROWS,
  CATALOG_OFF,
  CATALOG_ON,
  CATALOG_SMALL,
  SYSTEM,
} from './apps.fixtures';
import { AppsCatalogComponent } from './catalog.component';

const meta: Meta<AppsCatalogComponent> = {
  title: 'Panel/App catalog',
  component: AppsCatalogComponent,
};

export default meta;
type Story = StoryObj<AppsCatalogComponent>;

const NONE = { data: [], total: 0 };

function answered(catalog: HostingCatalog, installed: unknown = NONE): Story {
  const calls: Record<string, Envelope> = {
    [HOSTING_CATALOG]: okEnvelope(catalog),
    [APP_LIST]: okEnvelope(installed),
    [APP_CATALOG]: okEnvelope(APP_OFFERS),
    [SYSTEM_GET]: okEnvelope(SYSTEM),
  };
  return { decorators: [withKeel({ messages: en, calls })] };
}

export const Empty: Story = answered(CATALOG_ON);

export const Installed: Story = answered(CATALOG_ON, { data: APP_ROWS, total: APP_ROWS.length });

export const ContainersOff: Story = answered(CATALOG_OFF);

export const SmallServer: Story = answered(CATALOG_SMALL);
