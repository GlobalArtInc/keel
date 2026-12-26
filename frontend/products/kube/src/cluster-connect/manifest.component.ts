import { Clipboard } from '@angular/cdk/clipboard';
import { DOCUMENT } from '@angular/common';
import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import { saveFile } from '@globalart/keel/forms';
import { RETRY_KEY } from '@globalart/keel/renderer';
import { PhxButtonComponent, PhxErrorComponent, PhxToastService } from '@globalart/phoenix-ui';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { KEYS, MANIFEST_FILE } from './connect';

const EDITOR_HEIGHT = 320;

@Component({
  selector: 'keel-kube-manifest',
  imports: [ReactiveFormsModule, PhxButtonComponent, PhxCodeEditorComponent, PhxErrorComponent],
  template: `
    @if (message(); as text) {
      <phx-error [text]="text" [retryLabel]="t(retry)" (retry)="retried.emit()" />
    }
    @defer (on immediate) {
      <phx-code-editor
        class="manifest"
        readonly
        language="yaml"
        [label]="t(keys.file)"
        [height]="height"
        [formControl]="control()"
      />
    }
    <div class="buttons">
      <button
        phxButton
        type="button"
        icon="copy"
        class="copy"
        [disabled]="!fresh()"
        (click)="copy()"
      >
        {{ t(keys.copy) }}
      </button>
      <button
        phxButton
        type="button"
        icon="download"
        class="download"
        [disabled]="!fresh()"
        (click)="download()"
      >
        {{ t(keys.download) }}
      </button>
    </div>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeManifestComponent {
  readonly control = input.required<FormControl<string>>();
  readonly fresh = input.required<boolean>();
  readonly message = input<string | null>(null);
  readonly retried = output<void>();

  readonly keys = KEYS;
  readonly retry = RETRY_KEY;
  readonly height = EDITOR_HEIGHT;

  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly clipboard = inject(Clipboard);
  private readonly document = inject(DOCUMENT);

  t(key: string): string {
    return this.i18n.t(key);
  }

  copy(): void {
    if (this.clipboard.copy(this.control().value)) {
      this.toasts.success(this.t(KEYS.copied));
    } else {
      this.toasts.danger(this.t(KEYS.copyFailed));
    }
  }

  download(): void {
    const blob = new Blob([this.control().value], { type: 'application/yaml' });
    saveFile({ blob, filename: MANIFEST_FILE }, this.document);
  }
}
