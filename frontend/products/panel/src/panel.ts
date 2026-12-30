import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { ConfigEditorComponent } from './config-editor/config-editor.component';
import { CONFIG_EDITOR } from './config-editor/config';
import { FileManagerComponent } from './file-manager/file-manager.component';
import { FILE_MANAGER } from './file-manager/files';
import { MailDomainCreateComponent } from './mail-domain/mail-domain-create.component';
import { MAIL_CHECK, MAIL_CREATE } from './mail-domain/mail-domain';
import { MailDomainComponent } from './mail-domain/mail-domain.component';

export const PANEL_ID = 'panel';

export const PANEL_BRAND = 'KeelPanel';

export const PANEL_ICON = 'layers';

export const PANEL_VIEWS: readonly KeelView[] = [
  { func: FILE_MANAGER, component: FileManagerComponent },
  { func: CONFIG_EDITOR, component: ConfigEditorComponent },
  { func: MAIL_CHECK, component: MailDomainComponent },
  { func: MAIL_CREATE, component: MailDomainCreateComponent },
];

export function provideKeelPanel(): EnvironmentProviders {
  return provideKeelViews(PANEL_VIEWS);
}
