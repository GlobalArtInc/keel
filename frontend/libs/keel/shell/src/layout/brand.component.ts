import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';
import type { BrandView } from './sidebar';

export type BrandSize = 'menu' | 'page';

export function markImage(mark: string): string {
  return `url("${mark}")`;
}

@Component({
  selector: 'keel-brand',
  template: `
    @if (image(); as image) {
      <span class="sign" aria-hidden="true" [style.--keel-brand-mark]="image"></span>
      <span class="brand" [attr.title]="title()">{{ brand().name }}</span>
    } @else if (brand().logo !== null) {
      <img class="logo" [src]="brand().logo" [alt]="brand().name" />
    } @else {
      <span class="brand plain" [attr.title]="title()">{{ brand().name }}</span>
    }
  `,
  styles: `
    :host {
      display: flex;
      gap: 6px;
      align-items: center;
      min-width: 0;
      max-width: 100%;
      color: var(--phx-ink);
    }
    :host([data-size='page']) {
      justify-content: center;
      gap: 9px;
    }
    .sign {
      flex: none;
      width: 19px;
      height: 19px;
      background: var(--phx-accent);
      mask-image: var(--keel-brand-mark);
      mask-repeat: no-repeat;
      mask-position: left center;
      mask-size: contain;
    }
    .brand {
      min-width: 0;
      overflow: hidden;
      font:
        600 14px / 18px 'Albert Sans',
        var(--phx-font-sans);
      letter-spacing: -0.02em;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .plain {
      font: var(--phx-heading-18);
      letter-spacing: normal;
    }
    .logo {
      display: block;
      max-width: 100%;
      max-height: var(--phx-control-height);
    }
    :host([data-size='page']) .sign {
      width: 30px;
      height: 30px;
    }
    :host([data-size='page']) .brand {
      font-size: 28px;
      line-height: 34px;
    }
    :host([data-size='page']) .plain {
      font: var(--phx-heading-25);
    }
  `,
  host: {
    '[attr.data-size]': 'size()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelBrandComponent {
  readonly brand = input.required<BrandView>();
  readonly size = input.required<BrandSize>();

  protected readonly image = computed(() => {
    const mark = this.brand().mark;
    return mark === null ? null : markImage(mark);
  });
  protected readonly title = computed(() => (this.size() === 'menu' ? this.brand().name : null));
}
