import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import type { OverviewEntry } from './overview';

@Component({
  selector: 'keel-kube-object-name',
  template: `
    @if (target(); as target) {
      <button type="button" class="link name" (click)="opened.emit(target)">
        {{ entry().name }}
      </button>
    } @else {
      <span class="name">{{ entry().name }}</span>
    }
    <span class="meta">{{ meta() }}</span>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
    }
    .link {
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      text-align: left;
      overflow-wrap: anywhere;
      cursor: pointer;
      background: none;
      border: 0;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .meta {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectNameComponent {
  readonly entry = input.required<Pick<OverviewEntry, 'name' | 'object'>>();
  readonly meta = input.required<string>();
  readonly linked = input(false);

  readonly opened = output<string>();

  protected readonly target = computed(() => (this.linked() ? this.entry().object : null));
}
