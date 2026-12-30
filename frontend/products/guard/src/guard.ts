import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { GUARD_FIREWALL, KEYS } from './firewall/firewall';
import { GuardFirewallComponent } from './firewall/firewall.component';

export const GUARD_ID = 'guard';

export const GUARD_BRAND = 'KeelGuard';

export const GUARD_ICON = 'shield';

export const GUARD_VIEWS: readonly KeelView[] = [
  { func: GUARD_FIREWALL, component: GuardFirewallComponent, title: KEYS.title },
];

export function provideKeelGuard(): EnvironmentProviders {
  return provideKeelViews(GUARD_VIEWS);
}
