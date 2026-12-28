import { ChangeDetectionStrategy, Component, input, signal } from '@angular/core';
import { PhxContentToggleComponent, PhxPanelComponent } from '@globalart/phoenix-ui';

@Component({
  selector: 'keel-containers-card',
  imports: [PhxContentToggleComponent, PhxPanelComponent],
  template: `
    <phx-panel padding="compact">
      <phx-content-toggle [title]="heading()" [(open)]="open">
        <div class="content">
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
    @media (hover: hover) {
      phx-content-toggle ::ng-deep .header:hover {
        background-color: transparent;
      }
    }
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
      gap: 12px;
      min-width: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersCardComponent {
  readonly heading = input.required<string>();

  protected readonly open = signal(true);
}
