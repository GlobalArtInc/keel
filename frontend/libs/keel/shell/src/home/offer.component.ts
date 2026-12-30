import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { Router } from '@angular/router';
import { isIconName } from '@globalart/keel/forms';
import type { HomeOffer, HomeOfferItem } from '@globalart/keel/meta';
import { KeelNavigation } from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxIconComponent,
  PhxTextButtonComponent,
  type PhxIconName,
} from '@globalart/phoenix-ui';

export interface OfferItemView {
  item: HomeOfferItem;
  icon: PhxIconName | null;
}

@Component({
  selector: 'keel-home-offer',
  imports: [PhxButtonComponent, PhxIconComponent, PhxTextButtonComponent],
  template: `
    <h2 class="title">{{ title() }}</h2>
    @if (offer().text; as text) {
      <p class="text">{{ text }}</p>
    }
    <ul class="items">
      @for (view of views(); track view.item.id) {
        <li class="item" [attr.data-offer]="view.item.id" [style.--h]="view.item.hue">
          <span class="picture">
            @if (view.icon !== null) {
              <phx-icon [name]="view.icon" [size]="24" />
            }
          </span>
          <span class="about">
            <span class="name">{{ view.item.name }}</span>
            <span class="note">{{ view.item.note }}</span>
          </span>
          <button
            [phxButton]="view.item.main ? 'primary' : 'default'"
            type="button"
            [disabled]="view.item.disabled"
            (click)="run(view.item)"
          >
            {{ view.item.action }}
          </button>
        </li>
      }
    </ul>
    <div class="foot">
      @if (offer().more; as label) {
        <a phxTextButton="link" class="more" [href]="moreUrl()" (click)="more.emit($event)">
          {{ label }}
        </a>
      }
      <button phxTextButton="link" type="button" class="hide" (click)="hide.emit()">
        {{ hideLabel() }}
      </button>
    </div>
  `,
  styles: `
    :host {
      display: block;
      padding: 24px;
      background: linear-gradient(120deg, var(--phx-accent-soft), var(--phx-surface) 62%);
      border-radius: 12px;
    }
    .title {
      margin: 0 0 6px;
      font: 500 22px/28px var(--phx-font-sans);
      color: var(--phx-ink);
    }
    .text {
      max-width: 660px;
      margin: 0 0 18px;
      font: var(--phx-text-14);
      line-height: 20px;
      color: var(--phx-ink);
    }
    .items {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: 12px;
      margin: 0;
      padding: 0;
      list-style: none;
    }
    .item {
      display: flex;
      gap: 14px;
      align-items: center;
      padding: 14px;
      background-color: var(--phx-ground);
      border-radius: 12px;
    }
    .picture {
      display: flex;
      flex: none;
      align-items: center;
      justify-content: center;
      width: 44px;
      height: 44px;
      color: light-dark(oklch(40% 0.12 var(--h)), oklch(84% 0.09 var(--h)));
      background-color: light-dark(oklch(94% 0.04 var(--h)), oklch(36% 0.07 var(--h)));
      border-radius: 12px;
    }
    .about {
      display: flex;
      flex: 1;
      flex-direction: column;
      min-width: 0;
      overflow-wrap: break-word;
    }
    .name {
      font: 500 16px/20px var(--phx-font-sans);
      color: var(--phx-ink);
    }
    .note {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .foot {
      display: flex;
      flex-wrap: wrap;
      gap: 6px 20px;
      margin-top: 16px;
      font: var(--phx-text-14);
    }
    .hide {
      margin-left: auto;
      color: var(--phx-ink-muted);
    }
    @media (max-width: 959px) {
      .items {
        grid-template-columns: minmax(0, 1fr);
      }
    }
    @media (max-width: 640px) {
      :host {
        padding: 16px;
      }
      .title {
        font-size: 20px;
        line-height: 26px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomeOfferComponent {
  readonly title = input.required<string>();
  readonly offer = input.required<HomeOffer>();
  readonly moreUrl = input.required<string>();
  readonly hideLabel = input.required<string>();
  readonly more = output<MouseEvent>();
  readonly hide = output<void>();

  private readonly navigation = inject(KeelNavigation);
  private readonly router = inject(Router);

  protected readonly views = computed<OfferItemView[]>(() =>
    this.offer().items.map((item) => ({
      item,
      icon: isIconName(item.icon) ? item.icon : null,
    })),
  );

  protected run(item: HomeOfferItem): void {
    void this.router.navigateByUrl(
      this.navigation.url({ screen: item.screen, params: item.params }),
    );
  }
}
