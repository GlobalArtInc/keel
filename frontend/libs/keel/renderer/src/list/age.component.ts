import { ChangeDetectionStrategy, Component, input } from '@angular/core';

@Component({
  selector: 'keel-age',
  template: `<span aria-hidden="true">{{ age() }}</span
    ><span class="sr">{{ full() }}</span>`,
  styles: `
    .sr {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      white-space: nowrap;
      clip-path: inset(50%);
    }
  `,
  host: { '[attr.title]': 'full()' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAgeComponent {
  readonly age = input.required<string>();
  readonly full = input.required<string>();
}
