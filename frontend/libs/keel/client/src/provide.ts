import { makeEnvironmentProviders, type EnvironmentProviders } from '@angular/core';
import { PhxToastService } from '@globalart/phoenix-ui';
import { KeelClient, KeelHttpClient } from './client';
import { KeelToastService } from './toasts';

export function provideKeelClient(): EnvironmentProviders {
  return makeEnvironmentProviders([
    { provide: KeelClient, useExisting: KeelHttpClient },
    { provide: PhxToastService, useClass: KeelToastService },
  ]);
}
