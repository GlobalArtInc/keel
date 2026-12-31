import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { RETRY_KEY, describeError, keelPagePath } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { OVERVIEW_KEYS, type OverviewAnswer, type OverviewSource } from './overview';
import { KubeRefusalComponent } from './refusal.component';

@Component({
  selector: 'keel-kube-overview-frame',
  imports: [
    KubeRefusalComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (source().page(); as page) {
      <div class="page">
        <phx-page-header compact [title]="page.cluster.name" [prefix]="path()">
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
          <keel-kube-refusal
            [refusal]="refusal"
            [cluster]="page.cluster.id"
            [screens]="source().screens()"
            (retried)="source().load()"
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
  styleUrls: ['./page.css', './header.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeOverviewFrameComponent {
  readonly source = input.required<OverviewSource<OverviewAnswer>>();
  readonly heading = input.required<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = OVERVIEW_KEYS;
  protected readonly path = keelPagePath(() => this.source().func);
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
