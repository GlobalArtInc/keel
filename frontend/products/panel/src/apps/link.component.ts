import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelNavigation, type ScreenTarget } from '@globalart/keel/renderer';

@Component({
  selector: 'panel-app-link',
  template: `<a [href]="href()" (click)="open($event)"><ng-content /></a>`,
  styles: `
    a {
      color: var(--phx-accent-text);
      overflow-wrap: anywhere;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppLinkComponent {
  private readonly navigation = inject(KeelNavigation);

  readonly target = input.required<ScreenTarget>();

  protected readonly href = computed(() => this.navigation.url(this.target()));

  protected open(event: MouseEvent): void {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey) {
      return;
    }
    event.preventDefault();
    void this.navigation.screen(this.target());
  }
}
