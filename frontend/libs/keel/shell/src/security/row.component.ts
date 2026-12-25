import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { KeelMethodIconComponent } from '@globalart/keel/renderer';

let sequence = 0;

@Component({
  selector: 'keel-security-row',
  imports: [KeelMethodIconComponent],
  template: `
    <div class="row">
      <span class="tile"><keel-method-icon [kind]="kind()" /></span>
      <div class="about">
        <div class="name" [id]="nameId">{{ name() }}</div>
        @if (note(); as text) {
          <div class="note">{{ text }}</div>
        }
        <ng-content />
      </div>
      <div class="action"><ng-content select="[keelRowAction]" /></div>
    </div>
  `,
  styles: `
    :host {
      display: block;
      container-type: inline-size;
      border-top: 1px solid var(--phx-line);
    }
    .row {
      display: flex;
      gap: 14px;
      align-items: center;
      padding: 12px 0;
    }
    .tile {
      display: grid;
      flex: none;
      place-items: center;
      width: 40px;
      height: 40px;
      background-color: var(--phx-ground-deep);
      border-radius: 10px;
    }
    .about {
      flex: 1 1 0;
      min-width: 0;
      font: 400 14px/20px var(--phx-font-sans);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .name {
      font: 500 15px/20px var(--phx-font-sans);
      color: var(--phx-ink);
    }
    .action {
      flex: none;
    }
    .action:empty {
      display: none;
    }
    @container (max-width: 480px) {
      .row {
        flex-wrap: wrap;
      }
      .about {
        flex-basis: calc(100% - 54px);
      }
      .action {
        margin-left: 54px;
      }
    }
  `,
  host: {
    '[attr.data-row]': 'kind()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelSecurityRowComponent {
  readonly nameId = `keel-security-row-${++sequence}`;
  readonly kind = input.required<string>();
  readonly name = input.required<string>();
  readonly note = input<string | null>(null);
}
