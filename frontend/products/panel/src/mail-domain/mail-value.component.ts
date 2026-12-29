import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';
import { valueParts } from './mail-domain';

@Component({
  selector: 'panel-mail-value',
  template: `@for (part of parts(); track $index) {
    <span [class.whole]="part.whole">{{ part.text }}</span>
  }`,
  styles: `
    .whole {
      white-space: nowrap;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MailValueComponent {
  readonly value = input.required<string>();

  protected readonly parts = computed(() => valueParts(this.value()));
}
