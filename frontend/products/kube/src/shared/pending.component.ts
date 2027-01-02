import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { RETRY_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { injectAside } from './aside';

@Component({
  selector: 'keel-kube-pending',
  imports: [PhxErrorComponent, PhxLoaderComponent, PhxNotFoundComponent, PhxPanelComponent],
  template: `
    @if (failure(); as error) {
      @if (error.code === 'not_found') {
        <phx-not-found [title]="describe(error)" [actionLabel]="null" />
      } @else {
        <phx-panel [plain]="beside">
          <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="retried.emit()" />
        </phx-panel>
      }
    } @else {
      <phx-panel [plain]="beside">
        <div class="loading"><phx-loader [size]="24" /></div>
      </phx-panel>
    }
  `,
  styles: `
    :host {
      display: contents;
    }
    div.loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePendingComponent {
  readonly failure = input.required<CallError | null>();

  readonly retried = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly beside = injectAside() !== null;
  protected readonly retry = RETRY_KEY;

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }
}
