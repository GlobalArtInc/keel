import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import type { ConfirmPreview } from '@globalart/keel/meta';
import {
  PHX_LABELS,
  PHX_MODAL_DATA,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxModalFooterComponent,
  PhxModalRef,
} from '@globalart/phoenix-ui';

export const REFUSAL_WIDTH = 400;

@Component({
  selector: 'keel-refusal',
  imports: [PhxBannerComponent, PhxButtonComponent, PhxModalFooterComponent],
  template: `
    @if (preview.banner) {
      <phx-banner [status]="preview.banner_status ?? 'info'">{{ preview.banner }}</phx-banner>
    }
    @if (preview.text) {
      <p>{{ preview.text }}</p>
    }
    @for (item of preview.items; track $index) {
      <div class="item">{{ item }}</div>
    }
    <phx-modal-footer align="end">
      <button
        phxButton="transparent"
        rounded
        type="button"
        data-refusal-close
        (click)="ref.close()"
      >
        {{ labels.close }}
      </button>
    </phx-modal-footer>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 12px;
      overflow-wrap: anywhere;
    }
    p {
      margin: 0;
      font: var(--phx-heading-14);
    }
    .item {
      font: var(--phx-text-14);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelRefusalComponent {
  protected readonly preview = inject<ConfirmPreview>(PHX_MODAL_DATA);
  protected readonly ref = inject(PhxModalRef);
  protected readonly labels = inject(PHX_LABELS);
}
