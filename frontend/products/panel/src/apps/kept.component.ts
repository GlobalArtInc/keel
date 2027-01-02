import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { SEARCH_PARAM, type ScreenTarget } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxPanelComponent,
  PhxPropComponent,
  PhxPropListComponent,
} from '@globalart/phoenix-ui';
import { KEYS, appName, type AppShown } from './apps';
import { AppLinkComponent } from './link.component';
import { USER_LIST } from './show';
import { FACT_STYLES, PAIR_STYLES } from './show.styles';
import { AppVolumesComponent } from './volumes.component';

@Component({
  selector: 'panel-app-kept',
  imports: [
    AppLinkComponent,
    AppVolumesComponent,
    PhxBannerComponent,
    PhxPanelComponent,
    PhxPropComponent,
    PhxPropListComponent,
  ],
  template: `
    <phx-banner class="kept" status="info" [title]="t(keys.keptTitle)">
      {{ t(keys.keptText) }}
    </phx-banner>
    <div class="pair even">
      <div class="col">
        <phx-panel class="left" [title]="t(keys.keptLeft)">
          <panel-app-volumes [app]="shown().app" [volumes]="shown().volumes" />
        </phx-panel>
      </div>
      <div class="col">
        <phx-panel class="known" [title]="t(keys.keptKnown)">
          <phx-prop-list [labelWidth]="150">
            <phx-prop muted [label]="t(keys.chosenAddress)">
              <span class="val">{{ shown().domain }}</span>
            </phx-prop>
            <phx-prop muted [label]="t(keys.chosenUser)">
              <span class="val">
                <panel-app-link [target]="userTarget()">{{ shown().user }}</panel-app-link>
              </span>
            </phx-prop>
            @if (shown().dnsRecord) {
              <phx-prop muted class="dns" [label]="t(keys.cardDns)">
                <span class="val">{{ t(keys.cardDnsAdded) }}</span>
              </phx-prop>
            }
            <phx-prop muted [label]="t(keys.keptSecrets)">
              <span class="val">{{ t(keys.keptSecretsText) }}</span>
            </phx-prop>
          </phx-prop-list>
        </phx-panel>
        <phx-banner class="warning" status="warning">{{ t(keys.keptWarning) }}</phx-banner>
      </div>
    </div>
  `,
  styles: [
    PAIR_STYLES,
    FACT_STYLES,
    `
      :host {
        display: flex;
        flex-direction: column;
        gap: 16px;
        min-width: 0;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppKeptComponent {
  private readonly i18n = inject(KeelI18n);

  readonly shown = input.required<AppShown>();

  protected readonly keys = KEYS;
  protected readonly userTarget = computed<ScreenTarget>(() => ({
    screen: USER_LIST,
    params: { [SEARCH_PARAM]: this.shown().user },
  }));

  protected t(key: string): string {
    return this.i18n.t(key, { app: appName(this.shown().app), domain: this.shown().domain });
  }
}
