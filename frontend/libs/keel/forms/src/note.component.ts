import { DOCUMENT } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { KeelClient, KeelI18n, type DownloadResult } from '@globalart/keel/client';
import type { PageNote } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { saveFile } from './save';
import { unreachable } from './submit';

@Component({
  selector: 'keel-note',
  imports: [PhxBannerComponent, PhxButtonComponent, PhxClipboardComponent],
  template: `
    <phx-banner class="banner" [status]="tone()">
      <p class="note__text">{{ text() }}</p>
      @if (note().command; as command) {
        <div class="note__command">
          <pre class="note__code" tabindex="0"><code>{{ command }}</code></pre>
          <phx-clipboard class="note__copy" [text]="command" />
        </div>
      }
      @if (note().download) {
        <div class="note__actions">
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
        </div>
      }
    </phx-banner>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .note__text {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    .note__command,
    .note__actions {
      margin-top: 12px;
    }
    .note__command {
      display: flex;
      align-items: flex-start;
      gap: 8px;
      min-width: 0;
      padding: 8px 8px 8px 12px;
      border-radius: var(--phx-radius-medium);
      background-color: var(--phx-tonal);
    }
    .note__code {
      flex: 1 1 auto;
      min-width: 0;
      margin: 0;
      padding-block: calc((var(--phx-control-height-compact, 26px) - 1.125rem) / 2);
      font: var(--phx-mono-14);
      color: var(--phx-ink);
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      overflow-x: auto;
    }
    .note__code code {
      font: inherit;
    }
    .note__copy {
      flex-shrink: 0;
    }
    .note__actions {
      display: flex;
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
