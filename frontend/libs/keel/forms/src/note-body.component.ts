import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { PhxBannerComponent, PhxCommandLineComponent, type PhxStatus } from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-note-body',
  imports: [PhxBannerComponent, PhxCommandLineComponent],
  template: `
    <phx-banner class="banner" [status]="tone()" [title]="heading()">
      @if (text(); as words) {
        <p class="note__text">{{ words }}</p>
      }
      @if (command(); as line) {
        <phx-command-line class="note__command" wrap tonal [text]="line" />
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
