import { NgTemplateOutlet } from '@angular/common';
import { ChangeDetectionStrategy, Component, input, model, output } from '@angular/core';
import { PhxContentToggleComponent, PhxPanelComponent } from '@globalart/phoenix-ui';
import { injectAside } from './aside';

@Component({
  selector: 'keel-kube-card',
  imports: [NgTemplateOutlet, PhxContentToggleComponent, PhxPanelComponent],
  template: `
    @if (aside === null) {
      <phx-panel padding="compact">
        <phx-content-toggle [title]="heading()" [(open)]="open">
          @if (count(); as count) {
            <span phxContentToggleExtra class="note">{{ count }}</span>
          }
          <ng-container *ngTemplateOutlet="body" />
        </phx-content-toggle>
      </phx-panel>
    } @else {
      @if (!bare()) {
        <div class="head">
          <h2>{{ heading() }}</h2>
          @if (count(); as count) {
            <span class="note">{{ count }}</span>
          }
          @if (action(); as action) {
            <button
              type="button"
              class="more"
              [attr.aria-label]="actionLabel()"
              (click)="acted.emit()"
            >
              {{ action }}
            </button>
          }
        </div>
      }
      <ng-container *ngTemplateOutlet="body" />
    }
    <ng-template #body>
      <div class="content">
        @if (note(); as text) {
          <p class="narrowed">{{ text }}</p>
        }
        <ng-content />
      </div>
    </ng-template>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .head {
      display: flex;
      gap: 12px;
      align-items: baseline;
      margin-bottom: 8px;
    }
    h2 {
      flex: 1;
      margin: 0;
      font: var(--phx-heading-18);
      color: var(--phx-ink);
    }
    .note {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      white-space: nowrap;
    }
    .more {
      padding: 0;
      font: var(--phx-text-14);
      color: var(--phx-accent-text);
      cursor: pointer;
      background: none;
      border: 0;
    }
    .more:focus-visible {
      outline: var(--phx-focus-ring);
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
  readonly count = input<string | null>(null);
  readonly action = input<string | null>(null);
  readonly actionLabel = input<string | null>(null);
  readonly bare = input(false);

  readonly open = model(true);

  readonly acted = output<void>();

  protected readonly aside = injectAside();
}
