import { ChangeDetectionStrategy, Component, input, model } from '@angular/core';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import { injectAside } from './aside';

@Component({
  selector: 'keel-kube-card',
  imports: [PhxPanelComponent],
  template: `
    <phx-panel
      padding="compact"
      stacked
      [plain]="aside !== null"
      [collapsible]="aside === null"
      [title]="aside !== null && bare() ? null : heading()"
      [note]="count()"
      [description]="note()"
      [(open)]="open"
    >
      <ng-container ngProjectAs="[phxPanelActions]">
        <ng-content select="[phxPanelActions]" />
      </ng-container>
      <ng-content />
    </phx-panel>
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCardComponent {
  readonly heading = input.required<string>();
  readonly note = input<string | null>(null);
  readonly count = input<string | null>(null);
  readonly bare = input(false);

  readonly open = model(true);

  protected readonly aside = injectAside();
}
