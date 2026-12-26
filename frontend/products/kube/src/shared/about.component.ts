import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import type { FactLine } from '../object/format';
import { OBJECT_KEYS, type Label, type Opening } from '../object/object';
import { KubeCardComponent } from './card.component';

@Component({
  selector: 'keel-kube-about',
  imports: [KubeCardComponent, KubeUnavailableComponent],
  template: `
    @if (lines().length) {
      <keel-kube-card data-section="facts" [heading]="t(keys.about)">
        <dl class="facts">
          @for (line of lines(); track line.id) {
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
          }
        </dl>
      </keel-kube-card>
    }
    @if (labels().length) {
      <keel-kube-card data-section="labels" [heading]="t(keys.labels)">
        <dl class="facts">
          @for (label of labels(); track $index) {
            <dt>{{ label.name }}</dt>
            <dd>{{ label.value }}</dd>
          }
        </dl>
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
  `,
  styleUrl: './facts.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAboutComponent {
  readonly lines = input.required<readonly FactLine[]>();
  readonly labels = input.required<readonly Label[]>();

  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = OBJECT_KEYS;

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
