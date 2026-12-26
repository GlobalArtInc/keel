import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { RETRY_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxEmptyComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { OVERVIEW_KEYS, type OverviewAnswer, type OverviewSource } from './overview';

@Component({
  selector: 'keel-kube-overview-frame',
  imports: [
    PhxBannerComponent,
    PhxButtonComponent,
    PhxEmptyComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (source().page(); as page) {
      <div class="page">
        <phx-page-header [title]="page.cluster.name">
          <span phxTitleSuffix class="place">{{ heading() }}</span>
          <div phxToolbar class="buttons">
            <button
              phxButton
              type="button"
              icon="refresh-cw"
              class="refresh"
              (click)="source().load()"
            >
              {{ t(keys.refresh) }}
            </button>
          </div>
        </phx-page-header>

        @if (source().reader.failure(); as error) {
          <phx-banner class="stale" status="warning">
            {{ staleText(error) }}
            <button
              phxBannerActions
              phxButton
              type="button"
              class="reload"
              (click)="source().load()"
            >
              {{ t(retry) }}
            </button>
          </phx-banner>
        }
        @if (source().failed(); as error) {
          <phx-banner class="failed" status="danger" role="alert">{{ describe(error) }}</phx-banner>
        }

        @if (page.refusal; as refusal) {
          <phx-empty
            class="refusal"
            [attr.data-reason]="refusal.reason"
            [title]="refusal.title"
            [text]="refusal.text"
            [headingLevel]="2"
          />
        } @else {
          <ng-content />
        }
      </div>
    } @else {
      @if (source().reader.failure(); as error) {
        @if (error.code === 'not_found') {
          <phx-not-found [title]="describe(error)" [actionLabel]="null" />
        } @else {
          <phx-panel>
            <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="source().load()" />
          </phx-panel>
        }
      } @else {
        <phx-panel>
          <div class="loading"><phx-loader [size]="24" /></div>
        </phx-panel>
      }
    }
  `,
  styleUrl: './page.css',
  styles: `
    phx-empty {
      overflow-wrap: anywhere;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeOverviewFrameComponent {
  readonly source = input.required<OverviewSource<OverviewAnswer>>();
  readonly heading = input.required<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = OVERVIEW_KEYS;
  protected readonly retry = RETRY_KEY;

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  protected staleText(error: CallError): string {
    return this.i18n.t(OVERVIEW_KEYS.stale, { reason: this.describe(error) });
  }
}
