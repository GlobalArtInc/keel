import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { PhxBannerComponent, PhxClipboardComponent, type PhxStatus } from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-note-body',
  imports: [PhxBannerComponent, PhxClipboardComponent],
  template: `
    <phx-banner class="banner" [status]="tone()" [title]="heading()">
      @if (text(); as words) {
        <p class="note__text">{{ words }}</p>
      }
      @if (command(); as line) {
        <div class="note__command">
          <pre class="note__code" tabindex="0"><code>{{ line }}</code></pre>
          <phx-clipboard class="note__copy" [text]="line" />
        </div>
      }
      <div class="note__actions"><ng-content /></div>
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
      overflow-wrap: anywhere;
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
    .note__actions:empty {
      display: none;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelNoteBodyComponent {
  readonly tone = input.required<PhxStatus>();
  readonly heading = input<string | null>(null);
  readonly text = input<string | null>(null);
  readonly command = input<string | null>(null);
}
