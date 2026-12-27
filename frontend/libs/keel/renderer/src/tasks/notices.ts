import { Injectable, inject } from '@angular/core';
import { KeelCallError, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import { noticeOf, tellNotice, unreachable } from '@globalart/keel/forms';
import type { Descriptor } from '@globalart/keel/meta';
import { PhxToastService } from '@globalart/phoenix-ui';
import { NOTE_LOST_KEY, describeError } from '../messages';

function holdsList(data: unknown): boolean {
  if (Array.isArray(data)) {
    return data.length > 0;
  }
  return typeof data === 'object' && data !== null && Object.values(data).some(holdsList);
}

@Injectable({ providedIn: 'root' })
export class KeelNotices {
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);

  async tell(func: string, data: unknown, title: string, known?: Descriptor): Promise<boolean> {
    if (!holdsList(data)) {
      return false;
    }
    let descriptor = known;
    if (descriptor === undefined || descriptor.name !== func) {
      try {
        descriptor = await this.descriptors.get(func);
      } catch (error) {
        const failure = error instanceof KeelCallError ? error.error : unreachable(error);
        const reason = describeError(this.i18n, failure);
        this.toasts.warning(this.i18n.t(NOTE_LOST_KEY, { reason }), {
          title,
          timeout: 0,
          closable: true,
        });
        return true;
      }
    }
    const lines = noticeOf(descriptor, data);
    tellNotice(this.toasts, this.i18n, lines);
    return lines.length > 0;
  }
}
