import { okEnvelope, withKeel } from '@globalart/keel/testing';
import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import en from '../../../../../products/panel/crates/hosting-apps/i18n/en.json';
import {
  APP_CATALOG,
  APP_DEFAULTS,
  HOSTING_CATALOG,
  HOSTING_ZONE,
  NO_USER,
  SYSTEM_GET,
  type AppDefaults,
  type HostingCatalog,
} from './apps';
import { APP_OFFERS, CATALOG_OFF, CATALOG_ON, DEFAULTS, SYSTEM, ZONE } from './apps.fixtures';
import { AppsInstallComponent } from './install.component';

const meta: Meta<AppsInstallComponent> = {
  title: 'Panel/App installation',
  component: AppsInstallComponent,
};

export default meta;
type Story = StoryObj<AppsInstallComponent>;

const NO_USERS: AppDefaults = {
  ...DEFAULTS,
  user: null,
  users: [],
  blockers: [{ key: NO_USER, params: {}, text: 'There are no hosting users on the server yet' }],
};

function answered(catalog: HostingCatalog, defaults: AppDefaults = DEFAULTS): Story {
  const calls: Record<string, Envelope> = {
    [HOSTING_CATALOG]: okEnvelope(catalog),
    [APP_CATALOG]: okEnvelope(APP_OFFERS),
    [APP_DEFAULTS]: okEnvelope(defaults),
    [HOSTING_ZONE]: okEnvelope({ zone: ZONE }),
    [SYSTEM_GET]: okEnvelope(SYSTEM),
  };
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { app: 'wordpress' } } }],
      }),
      withKeel({ messages: en, calls }),
    ],
  };
}

export const Form: Story = answered(CATALOG_ON);

export const NoUsers: Story = answered(CATALOG_ON, NO_USERS);

export const ContainersOff: Story = answered(CATALOG_OFF);
