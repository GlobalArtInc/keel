import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { AppsAboutComponent } from './apps/about.component';
import {
  HOSTING_ABOUT,
  HOSTING_CATALOG,
  HOSTING_INSTALL,
  HOSTING_SHOW,
  KEYS,
  SITE_LIST,
} from './apps/apps';
import { AppsCatalogComponent } from './apps/catalog.component';
import { AppsInstallComponent } from './apps/install.component';
import { AppsShowComponent } from './apps/show.component';
import { ConfigEditorComponent } from './config-editor/config-editor.component';
import { CONFIG_EDITOR } from './config-editor/config';
import { FileManagerComponent } from './file-manager/file-manager.component';
import { FILE_MANAGER } from './file-manager/files';
import { MailDomainCreateComponent } from './mail-domain/mail-domain-create.component';
import { MAIL_CHECK, MAIL_CREATE } from './mail-domain/mail-domain';
import { MailDomainComponent } from './mail-domain/mail-domain.component';
import { SitesComponent } from './sites/sites.component';

export const PANEL_ID = 'panel';

export const PANEL_BRAND = 'KeelPanel';

export const PANEL_ICON = 'layers';

export const PANEL_VIEWS: readonly KeelView[] = [
  { func: HOSTING_ABOUT, component: AppsAboutComponent, title: KEYS.title },
  { func: HOSTING_INSTALL, component: AppsInstallComponent, title: KEYS.title },
  { func: HOSTING_SHOW, component: AppsShowComponent, title: KEYS.title },
  { func: FILE_MANAGER, component: FileManagerComponent },
  { func: CONFIG_EDITOR, component: ConfigEditorComponent },
  { func: HOSTING_CATALOG, component: AppsCatalogComponent },
  { func: MAIL_CHECK, component: MailDomainComponent },
  { func: MAIL_CREATE, component: MailDomainCreateComponent },
  { func: SITE_LIST, component: SitesComponent },
];

export function provideKeelPanel(): EnvironmentProviders {
  return provideKeelViews(PANEL_VIEWS);
}
