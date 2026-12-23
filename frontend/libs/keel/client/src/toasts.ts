import { Injectable, inject } from '@angular/core';
import { PhxToastRef, PhxToastService, type PhxToastConfig } from '@globalart/phoenix-ui';
import { KeelRestart } from './restart';

const SUPPRESSED = 'keel-restart-suppressed';

function nothing(): void {
  return undefined;
}

@Injectable()
export class KeelToastService extends PhxToastService {
  private readonly restart = inject(KeelRestart);

  override show(config: PhxToastConfig): PhxToastRef {
    if (config.status !== 'danger' || !this.restart.visible()) {
      return super.show(config);
    }
    const ref = new PhxToastRef(SUPPRESSED, nothing, nothing);
    ref.markClosed('programmatic');
    return ref;
  }
}
