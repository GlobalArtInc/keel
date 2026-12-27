import { DOCUMENT } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { KeelClient, KeelI18n, type DownloadResult } from '@globalart/keel/client';
import type { PageNote } from '@globalart/keel/meta';
import { PhxButtonComponent, PhxToastService } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { KeelNoteBodyComponent } from './note-body.component';
import { saveFile } from './save';
import { unreachable } from './submit';

@Component({
  selector: 'keel-note',
  imports: [KeelNoteBodyComponent, PhxButtonComponent],
  template: `
    <keel-note-body [tone]="tone()" [text]="text()" [command]="note().command ?? null">
      @if (note().download) {
        <button
          phxButton
          icon="download"
          type="button"
          class="note__download"
          [loading]="downloading()"
          [disabled]="downloading()"
          (click)="download()"
        >
          {{ downloadLabel() }}
        </button>
      }
    </keel-note-body>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
  `,
  host: {
    class: 'note',
    '[attr.data-tone]': 'tone()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelNoteComponent {
  readonly note = input.required<PageNote>();

  protected readonly downloading = signal(false);

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly document = inject(DOCUMENT);

  protected readonly tone = computed(() => this.note().tone ?? 'info');
  protected readonly text = computed(() => this.i18n.t(this.note().text));
  protected readonly downloadLabel = computed(() => this.i18n.t(this.note().download_label ?? ''));

  protected async download(): Promise<void> {
    const func = this.note().download;
    if (func === null || func === undefined || this.downloading()) {
      return;
    }
    this.downloading.set(true);
    const title = this.downloadLabel();
    try {
      const result = await firstValueFrom(this.client.download(func, {})).catch(
        (error: unknown): DownloadResult => ({ ok: false, error: unreachable(error) }),
      );
      if (!result.ok) {
        this.toasts.danger(this.i18n.t(result.error.key, result.error.params), { title });
      } else if ('file' in result) {
        saveFile(result.file, this.document);
      }
    } finally {
      this.downloading.set(false);
    }
  }
}
