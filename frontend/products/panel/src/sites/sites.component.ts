import { ChangeDetectionStrategy, Component } from '@angular/core';
import { KeelListComponent, injectKeelViewContext } from '@globalart/keel/renderer';
import type { Descriptor } from '@globalart/keel/meta';
import { SITE_LIST } from '../apps/apps';

function described(descriptor: Descriptor | undefined): Descriptor {
  if (descriptor === undefined) {
    throw new TypeError(`${SITE_LIST} has no descriptor`);
  }
  return descriptor;
}

@Component({
  selector: 'panel-sites',
  imports: [KeelListComponent],
  template: `<keel-list [descriptor]="descriptor" [params]="params" />`,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SitesComponent {
  private readonly context = injectKeelViewContext();

  protected readonly descriptor = described(this.context.descriptor);
  protected readonly params = this.context.params;
}
