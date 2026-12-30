import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import type { Reach } from './firewall';

@Component({
  selector: 'keel-guard-pill',
  template: '{{ text() }}',
  host: { '[attr.data-reach]': 'reach()' },
  styles: `
    :host {
      display: inline-block;
      padding: 3px 12px;
      border-radius: var(--phx-radius-full);
      font: var(--phx-text-14);
      color: var(--phx-ink);
      overflow-wrap: anywhere;
    }
    :host([data-reach='everyone']) {
      background: var(--phx-warning-soft-strong);
    }
    :host([data-reach='addresses']) {
      background: var(--phx-info-soft-strong);
    }
    :host([data-reach='server']) {
      background: var(--phx-success-soft-strong);
    }
    :host([data-reach='container']) {
      background: color-mix(in srgb, var(--phx-danger-soft-strong), var(--phx-info-soft-strong));
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardPillComponent {
  readonly reach = input.required<Reach>();
  readonly text = input.required<string>();
}
