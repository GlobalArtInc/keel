import { NgTemplateOutlet } from '@angular/common';
import { ChangeDetectionStrategy, Component, input, model } from '@angular/core';
import { PhxContentToggleComponent, PhxPanelComponent } from '@globalart/phoenix-ui';
import { injectAside } from './aside';

@Component({
  selector: 'keel-kube-card',
  imports: [NgTemplateOutlet, PhxContentToggleComponent, PhxPanelComponent],
  template: `
    @if (aside === null) {
      <phx-panel padding="compact">
        <phx-content-toggle [title]="heading()" [(open)]="open">
          <ng-container *ngTemplateOutlet="body" />
        </phx-content-toggle>
      </phx-panel>
    } @else {
      <h2>{{ heading() }}</h2>
      <ng-container *ngTemplateOutlet="body" />
    }
    <ng-template #body>
      <div class="content">
        <ng-content />
      </div>
    </ng-template>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    h2 {
      margin: 0 0 8px;
      font: var(--phx-heading-18);
      color: var(--phx-ink);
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
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCardComponent {
  readonly heading = input.required<string>();

  readonly open = model(true);

  protected readonly aside = injectAside();
}
