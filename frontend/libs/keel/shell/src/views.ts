import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { ASSISTANT_CREATE, ASSISTANT_LIST } from './assistant/assistant';
import { KeelAssistantFormComponent } from './assistant/assistant-form.component';
import { KeelAssistantListComponent } from './assistant/assistant-list.component';
import { METHOD_CREATE, METHOD_UPDATE } from './method/method';
import { KeelMethodFormComponent } from './method/method-form.component';
import { KeelSecurityComponent } from './security/security.component';
import { SECURITY_TITLE_KEY, TOTP_ENROLL } from './security/totp';
import { SETTINGS_SET } from './settings-value/setting';
import { KeelSettingsValueComponent } from './settings-value/settings-value.component';

export const SHELL_VIEWS: readonly KeelView[] = [
  { func: SETTINGS_SET, component: KeelSettingsValueComponent },
  { func: TOTP_ENROLL, component: KeelSecurityComponent, title: SECURITY_TITLE_KEY },
  { func: METHOD_CREATE, component: KeelMethodFormComponent },
  { func: METHOD_UPDATE, component: KeelMethodFormComponent },
  { func: ASSISTANT_LIST, component: KeelAssistantListComponent },
  { func: ASSISTANT_CREATE, component: KeelAssistantFormComponent },
];

export function provideKeelShellViews(): EnvironmentProviders {
  return provideKeelViews(SHELL_VIEWS);
}
