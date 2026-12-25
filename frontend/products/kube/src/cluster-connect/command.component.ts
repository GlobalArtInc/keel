import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { PhxClipboardComponent } from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-kube-command',
  imports: [PhxClipboardComponent],
  template: `
    <pre class="command" tabindex="0" [attr.aria-label]="label()"><code>{{ text() }}</code></pre>
    <phx-clipboard class="copy" [text]="text()" [label]="copyLabel()" />
  `,
  styles: `
    :host {
      display: flex;
      gap: 8px;
      align-items: flex-start;
      width: 100%;
      min-width: 0;
      padding: 4px 6px 4px 14px;
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-medium);
    }
    .command {
      flex: 1 1 auto;
      min-width: 0;
      margin: 0;
      padding-block: 4px;
      font: var(--phx-mono-14);
      color: var(--phx-ink);
      white-space: pre-wrap;
      overflow-wrap: anywhere;
    }
    .command code {
      font: inherit;
    }
    .copy {
      flex-shrink: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCommandComponent {
  readonly text = input.required<string>();
  readonly label = input.required<string>();
  readonly copyLabel = input.required<string>();
}
