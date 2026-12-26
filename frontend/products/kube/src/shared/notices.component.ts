import { ChangeDetectionStrategy, Component, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { RETRY_KEY, describeError } from '@globalart/keel/renderer';
import { PhxBannerComponent, PhxButtonComponent } from '@globalart/phoenix-ui';
import { OBJECT_KEYS, type Refusal } from '../object/object';

@Component({
  selector: 'keel-kube-notices',
  imports: [PhxBannerComponent, PhxButtonComponent],
  template: `
    @if (lost(); as refusal) {
      @if (refusal.reason === 'silent') {
        <phx-banner class="silent" status="warning" role="alert">
          {{ t(keys.silent) }}
          <button phxBannerActions phxButton type="button" class="retry" (click)="retried.emit()">
            {{ t(retry) }}
          </button>
        </phx-banner>
      } @else {
        <phx-banner class="lost-object" status="warning" role="alert">
          <strong>{{ refusal.title }}</strong> {{ refusal.text }}
        </phx-banner>
      }
    }
    @if (stale(); as error) {
      <phx-banner class="stale" status="warning">
        {{ t(keys.stale, { reason: describe(error) }) }}
        <button phxBannerActions phxButton type="button" class="reload" (click)="retried.emit()">
          {{ t(retry) }}
        </button>
      </phx-banner>
    }
    @if (failed(); as error) {
      <phx-banner class="failed" status="danger" role="alert">{{ describe(error) }}</phx-banner>
    }
  `,
  styles: `
    :host {
      display: contents;
    }
    phx-banner {
      display: block;
    }
    strong {
      font-weight: 600;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeNoticesComponent {
  readonly lost = input<Refusal | null>(null);
  readonly stale = input<CallError | null>(null);
  readonly failed = input<CallError | null>(null);

  readonly retried = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = OBJECT_KEYS;
  protected readonly retry = RETRY_KEY;

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }
}
