import { ChangeDetectionStrategy, Component, input, model } from '@angular/core';
import { PhxContentToggleComponent, PhxPanelComponent } from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-kube-card',
  imports: [PhxContentToggleComponent, PhxPanelComponent],
  template: `
    <phx-panel padding="compact">
      <phx-content-toggle [title]="heading()" [(open)]="open">
        <div class="content">
          @if (note(); as text) {
            <p class="narrowed">{{ text }}</p>
          }
          <ng-content />
        </div>
      </phx-content-toggle>
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    phx-content-toggle ::ng-deep .header {
      gap: 12px;
      height: auto;
      padding: 0;
      background-color: transparent;
      border-radius: var(--phx-radius-small);
    }
    phx-content-toggle ::ng-deep .header:hover,
    phx-content-toggle ::ng-deep .header:focus-visible {
      background-color: transparent;
    }
    phx-content-toggle ::ng-deep .title {
      font: var(--phx-heading-18);
    }
    phx-content-toggle ::ng-deep .chevron {
      order: -1;
    }
    .content {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 12px;
      min-width: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .content ::ng-deep p {
      margin: 0;
    }
    .narrowed {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCardComponent {
  readonly heading = input.required<string>();
  readonly note = input<string | null>(null);

  readonly open = model(true);
}
