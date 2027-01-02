import { TASK_GET } from '@globalart/keel/client';
import { KEEL_VIEW_CONTEXT } from '@globalart/keel/renderer';
import {
  keelDump,
  mergeMessages,
  okEnvelope,
  withKeel,
  type KeelDecorator,
  type WithKeelOptions,
} from '@globalart/keel/testing';
import { applicationConfig, type Meta, type StoryObj } from '@storybook/angular';
import containers from '../../../../../products/containers/crates/containers-apps/i18n/en.json';
import containersRu from '../../../../../products/containers/crates/containers-apps/i18n/ru.json';
import hosting from '../../../../../products/panel/crates/hosting-apps/i18n/en.json';
import hostingRu from '../../../../../products/panel/crates/hosting-apps/i18n/ru.json';
import { APP_CATALOG, APP_GET, APP_PASSWORD, APP_REMOVE, STACK_GET, type AppShown } from './apps';
import { APP_ID } from './apps.fixtures';
import { AppsShowComponent } from './show.component';
import {
  ADMIN_LOGIN,
  ADMIN_SECRET,
  APP_STACK,
  FAILED_INSTALL,
  INSTALLED,
  INSTALLING,
  KEPT_APP,
  NO_CERTIFICATE,
  OPERATION,
  PENDING_CERTIFICATE,
  REMOVAL,
  REMOVING_APP,
  SHOW_OFFERS,
  UNREMOVED,
  WAITING,
} from './show.fixtures';

const meta: Meta<AppsShowComponent> = {
  title: 'Panel/Applications/Show',
  component: AppsShowComponent,
};

export default meta;
type Story = StoryObj<AppsShowComponent>;

const en = mergeMessages(hosting, containers);
const ru = mergeMessages(hostingRu, containersRu);

function russian(options: WithKeelOptions): KeelDecorator {
  return (story) => {
    const { boot } = keelDump('admin');
    const principal = boot.principal ? { ...boot.principal, lang: 'ru' } : boot.principal;
    return withKeel({ ...options, boot: { ...boot, principal } })(story);
  };
}

function shown(detail: AppShown, lang: 'en' | 'ru' = 'en'): Story {
  const options: WithKeelOptions = {
    messages: lang === 'ru' ? ru : en,
    calls: {
      [APP_GET]: okEnvelope(detail),
      [APP_CATALOG]: okEnvelope(SHOW_OFFERS),
      [STACK_GET]: okEnvelope(APP_STACK),
      [TASK_GET]: okEnvelope({ ...OPERATION, message: '' }),
      [APP_PASSWORD]: okEnvelope({ login: ADMIN_LOGIN, password: ADMIN_SECRET }),
      [APP_REMOVE]: okEnvelope(REMOVAL),
    },
  };
  return {
    decorators: [
      applicationConfig({
        providers: [{ provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: APP_ID } } }],
      }),
      lang === 'ru' ? russian(options) : withKeel(options),
    ],
  };
}

export const Installing: Story = shown(INSTALLING);
export const Failed: Story = shown(FAILED_INSTALL);
export const FirstOpen: Story = shown(WAITING);
export const Running: Story = shown(INSTALLED);
export const NoCertificate: Story = shown(NO_CERTIFICATE);
export const CertificatePending: Story = shown(PENDING_CERTIFICATE);
export const Removing: Story = shown(REMOVING_APP);
export const NotRemoved: Story = shown(UNREMOVED);
export const DataKept: Story = shown(KEPT_APP);
export const InstallingRu: Story = shown(INSTALLING, 'ru');
export const FailedRu: Story = shown(FAILED_INSTALL, 'ru');
export const FirstOpenRu: Story = shown(WAITING, 'ru');
export const RunningRu: Story = shown(INSTALLED, 'ru');
export const NoCertificateRu: Story = shown(NO_CERTIFICATE, 'ru');
export const DataKeptRu: Story = shown(KEPT_APP, 'ru');
