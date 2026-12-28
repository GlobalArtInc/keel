import { OVERLAY_DEFAULT_CONFIG } from '@angular/cdk/overlay';
import { provideHttpClient, withFetch } from '@angular/common/http';
import {
  inject,
  type ApplicationRef,
  type EnvironmentProviders,
  type Provider,
  provideZoneChangeDetection,
} from '@angular/core';
import { bootstrapApplication } from '@angular/platform-browser';
import { provideKeelClient } from '@globalart/keel/client';
import { provideKeelWidgets, type KeelWidget } from '@globalart/keel/forms';
import { KEEL_SESSION_SWITCH, KEEL_WORKSPACE } from '@globalart/keel/renderer';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import type { LucideIcons } from 'lucide-angular';
import { provideKeelLabels } from './labels';
import { provideKeelProducts, type KeelProduct } from './products';
import { KeelSu } from './rail/su';
import { provideKeelRouter } from './routes';
import { KeelShellComponent } from './shell';
import { KeelWorkspace } from './workspace/workspace';

export interface KeelShellOptions {
  products?: readonly KeelProduct[];
  icons?: LucideIcons;
  widgets?: readonly KeelWidget[];
}

export function keelProviders(options: KeelShellOptions = {}): (Provider | EnvironmentProviders)[] {
  return [
    provideZoneChangeDetection(),
    { provide: OVERLAY_DEFAULT_CONFIG, useValue: { usePopover: false } },
    provideKeelRouter(),
    provideHttpClient(withFetch()),
    providePhoenixIcons(options.icons ?? {}),
    provideKeelClient(),
    provideKeelWidgets(options.widgets ?? []),
    provideKeelProducts(options.products ?? []),
    provideKeelLabels(),
    { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
    {
      provide: KEEL_SESSION_SWITCH,
      useFactory: () => {
        const su = inject(KeelSu);
        return () => su.adopt();
      },
    },
  ];
}

export function bootstrapKeel(options: KeelShellOptions = {}): Promise<ApplicationRef> {
  return bootstrapApplication(KeelShellComponent, { providers: keelProviders(options) });
}
