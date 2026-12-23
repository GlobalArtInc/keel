import { DOCUMENT } from '@angular/common';
import { Injectable, inject } from '@angular/core';
import { KeelClient, KeelI18n, type DownloadResult } from '@globalart/keel/client';
import { saveFile, unreachable } from '@globalart/keel/forms';
import type { DownloadLink } from '@globalart/keel/meta';
import { PhxToastService } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { describeError } from '../messages';

@Injectable({ providedIn: 'root' })
export class KeelDownloads {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly document = inject(DOCUMENT);

  async save(link: DownloadLink, title: string): Promise<DownloadResult> {
    const result = await firstValueFrom(this.client.download(link.function, link.params)).catch(
      (error: unknown): DownloadResult => ({ ok: false, error: unreachable(error) }),
    );
    if (!result.ok) {
      this.toasts.danger(describeError(this.i18n, result.error), { title });
    } else if ('file' in result) {
      saveFile(result.file, this.document);
    }
    return result;
  }
}
