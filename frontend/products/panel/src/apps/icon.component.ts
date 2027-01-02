import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';
import { PhxIconComponent } from '@globalart/phoenix-ui';
import { lookOf } from './apps';

export type AppIconSize = 'small' | 'medium' | 'big';

const PIXELS: Readonly<Record<AppIconSize, number>> = { small: 18, medium: 24, big: 32 };

@Component({
  selector: 'panel-app-icon',
  imports: [PhxIconComponent],
  template: `<phx-icon [name]="look().icon" [size]="pixels()" />`,
  host: {
    'aria-hidden': 'true',
    '[attr.data-size]': 'size()',
    '[style.--app-hue]': 'look().hue',
  },
  styles: `
    :host {
      display: flex;
      flex: none;
      align-items: center;
      justify-content: center;
      width: 44px;
      height: 44px;
      color: light-dark(oklch(40% 0.12 var(--app-hue)), oklch(84% 0.09 var(--app-hue)));
      background-color: light-dark(oklch(94% 0.04 var(--app-hue)), oklch(36% 0.07 var(--app-hue)));
      border-radius: 12px;
    }
    :host([data-size='small']) {
      width: 32px;
      height: 32px;
      border-radius: 8px;
    }
    :host([data-size='big']) {
      width: 64px;
      height: 64px;
      border-radius: 16px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppIconComponent {
  readonly app = input.required<string>();
  readonly size = input<AppIconSize>('medium');

  protected readonly look = computed(() => lookOf(this.app()));
  protected readonly pixels = computed(() => PIXELS[this.size()]);
}
