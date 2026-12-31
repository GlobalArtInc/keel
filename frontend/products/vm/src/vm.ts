import type { EnvironmentProviders } from '@angular/core';
import { provideKeelViews, type KeelView } from '@globalart/keel/renderer';
import { MACHINE_CREATE } from './machine-new/machine-new';
import { MachineNewComponent } from './machine-new/machine-new.component';

export const VM_ID = 'vm';

export const VM_BRAND = 'KeelVM';

export const VM_ICON = 'monitor';

export const VM_VIEWS: readonly KeelView[] = [
  { func: MACHINE_CREATE, component: MachineNewComponent },
];

export function provideKeelVm(): EnvironmentProviders {
  return provideKeelViews(VM_VIEWS);
}
