import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import type { FactLine } from '../object/format';
import { OBJECT_KEYS, type Label, type Opening } from '../object/object';
import { injectAside } from './aside';
import { KubeCardComponent } from './card.component';

@Component({
  selector: 'keel-kube-about',
  imports: [KubeCardComponent, KubeUnavailableComponent],
  template: `
    @if (lines().length) {
      <keel-kube-card data-section="facts" [heading]="t(keys.about)" [bare]="!titled()">
        <dl class="facts">
          @for (line of lines(); track line.id) {
            <div>
              <dt>{{ line.label }}</dt>
              <dd [attr.data-row]="line.id">
                @if (line.open; as open) {
                  <button type="button" class="link" (click)="opened.emit(open)">
                    {{ line.text }}
                  </button>
                } @else {
                  <span [class.mono]="line.mono">{{ line.text }}</span>
                }
                @if (line.missing; as why) {
                  <keel-kube-unavailable [why]="why" />
                }
              </dd>
            </div>
          }
        </dl>
      </keel-kube-card>
    }
    @if (labels().length) {
      <keel-kube-card data-section="labels" [heading]="t(keys.labels)">
        @if (beside) {
          <ul class="chips">
            @for (label of labels(); track $index) {
              <li>{{ label.name }}={{ label.value }}</li>
            }
          </ul>
        } @else {
          <dl class="facts">
            @for (label of labels(); track $index) {
              <div>
                <dt>{{ label.name }}</dt>
                <dd>{{ label.value }}</dd>
              </div>
            }
          </dl>
        }
      </keel-kube-card>
    }
  `,
  styles: `
    .facts {
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .link {
      align-self: flex-start;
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
    .mono {
      font-family: var(--phx-font-mono);
    }
    .chips {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      padding: 0;
      margin: 0;
      list-style: none;
    }
    .chips li {
      padding: 2px 12px;
      background: var(--phx-selected);
      border-radius: var(--phx-radius-small);
    }
  `,
  styleUrl: './facts.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAboutComponent {
  readonly lines = input.required<readonly FactLine[]>();
  readonly labels = input.required<readonly Label[]>();
  readonly titled = input(true);

  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);

  protected readonly beside = injectAside() !== null;
  protected readonly keys = OBJECT_KEYS;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
