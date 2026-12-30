import { ChangeDetectionStrategy, Component, booleanAttribute, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxChipComponent } from '@globalart/phoenix-ui';
import { RIGHT_COLORS, type AssistantRight, type RightColor } from './assistant';

const RIGHT_PREFIX = 'auth.assistant.';

@Component({
  selector: 'keel-assistant-rights',
  imports: [PhxChipComponent],
  template: `
    @for (right of rights(); track right) {
      <phx-chip [color]="colorOf(right)" [attr.data-right]="right">{{ wordOf(right) }}</phx-chip>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
      min-width: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAssistantRightsComponent {
  readonly rights = input.required<readonly AssistantRight[]>();
  readonly muted = input(false, { transform: booleanAttribute });

  private readonly i18n = inject(KeelI18n);

  protected colorOf(right: AssistantRight): RightColor {
    return this.muted() ? 'default' : RIGHT_COLORS[right];
  }

  protected wordOf(right: AssistantRight): string {
    return this.i18n.t(`${RIGHT_PREFIX}${right}`);
  }
}
