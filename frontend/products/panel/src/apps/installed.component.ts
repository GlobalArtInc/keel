import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { SEARCH_PARAM, type ScreenTarget } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxIconComponent,
  PhxPanelComponent,
  PhxPropComponent,
  PhxPropListComponent,
} from '@globalart/phoenix-ui';
import {
  KEYS,
  appName,
  certificateView,
  serviceWords,
  sizeText,
  versionNoteKey,
  type AppLimit,
  type AppShown,
  type StackMember,
} from './apps';
import { AppLinkComponent } from './link.component';
import { NO_VALUE, USER_LIST, workRows } from './show';
import { FACT_STYLES, PAIR_STYLES } from './show.styles';
import { AppVolumesComponent } from './volumes.component';

export interface WorkLine {
  service: string;
  name: string;
  text: string;
}

export interface CertificateLine {
  word: string;
  hint: string | null;
}

const DAY: Intl.DateTimeFormatOptions = { day: 'numeric', month: 'long', year: 'numeric' };

@Component({
  selector: 'panel-app-installed',
  imports: [
    AppLinkComponent,
    AppVolumesComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxIconComponent,
    PhxPanelComponent,
    PhxPropComponent,
    PhxPropListComponent,
  ],
  template: `
    @if (view().notice; as notice) {
      <phx-banner
        class="certificate-notice"
        [status]="notice.status"
        [title]="t(notice.title)"
        [attr.data-certificate]="view().kind"
      >
        @if (notice.reason) {
          <span class="reason">{{ notice.reason }}</span>
        }
        {{ t(notice.text) }}
      </phx-banner>
    }

    @if (shown().passwordWaiting) {
      <phx-banner class="done" status="success" [title]="t(keys.doneTitle)">
        {{ t(view().opens ? keys.doneText : keys.doneTextWaits) }}
        <button
          phxBannerActions
          [phxButton]="view().opens ? 'primary' : 'default'"
          type="button"
          icon="key-round"
          class="show-password"
          (click)="password.emit()"
        >
          {{ t(keys.passwordShow) }}
        </button>
      </phx-banner>
    }

    <div class="pair even">
      <div class="col">
        <phx-panel class="site" [title]="t(keys.cardSite)">
          <phx-prop-list [labelWidth]="150">
            <phx-prop muted [label]="t(keys.chosenAddress)">
              <span class="val">
                @if (view().opens) {
                  <a class="out" [href]="shown().url" target="_blank" rel="noopener noreferrer">
                    {{ shown().domain }}
                    <phx-icon name="external-link" [size]="14" />
                  </a>
                } @else {
                  {{ shown().domain }}
                }
              </span>
            </phx-prop>
            <phx-prop muted class="certificate" [label]="t(keys.formCertificate)">
              <span class="val">
                <span class="state" [attr.data-certificate]="view().kind">
                  {{ certificate().word }}
                </span>
                @if (certificate().hint; as hint) {
                  <span class="sub">{{ hint }}</span>
                }
              </span>
            </phx-prop>
            <phx-prop muted class="dns" [label]="t(keys.cardDns)">
              <span class="val">
                {{ t(shown().dnsRecord ? keys.cardDnsAdded : keys.cardDnsOwn) }}
              </span>
            </phx-prop>
            <phx-prop muted [label]="t(keys.chosenUser)">
              <span class="val">
                <panel-app-link [target]="userTarget()">{{ shown().user }}</panel-app-link>
              </span>
            </phx-prop>
          </phx-prop-list>
        </phx-panel>
        <phx-panel class="admin" [title]="t(keys.cardAdmin)">
          <phx-prop-list [labelWidth]="150">
            <phx-prop muted [label]="t(keys.passwordLogin)">
              <span class="val">{{ shown().adminLogin }}</span>
            </phx-prop>
            <phx-prop muted class="password-state" [label]="t(keys.passwordPassword)">
              <span class="val">
                {{ t(shown().passwordWaiting ? keys.passwordWaiting : keys.passwordGone) }}
              </span>
            </phx-prop>
          </phx-prop-list>
        </phx-panel>
      </div>
      <div class="col">
        <phx-panel class="data" [title]="t(keys.cardData)">
          <panel-app-volumes [app]="shown().app" [volumes]="shown().volumes" />
          @if (!shown().backedUp) {
            <phx-banner class="nocopy" status="warning">{{ t(keys.nocopyShort) }}</phx-banner>
          }
        </phx-panel>
        <phx-panel class="work" [title]="t(keys.cardWork)">
          <phx-prop-list [labelWidth]="150">
            @for (line of work(); track line.service) {
              <phx-prop muted [label]="line.name" [attr.data-service]="line.service">
                <span class="val">{{ line.text }}</span>
              </phx-prop>
            }
            <phx-prop muted [label]="t(keys.pageVersion)">
              <span class="val">
                {{ shown().version }}
                @if (versionNote(); as note) {
                  <span class="sub">{{ t(note) }}</span>
                }
              </span>
            </phx-prop>
          </phx-prop-list>
        </phx-panel>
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
      .reason {
        display: block;
      }
      .out {
        display: inline-flex;
        gap: 6px;
        align-items: center;
        color: var(--phx-accent-text);
      }
      .state {
        display: inline-flex;
        gap: 8px;
        align-items: center;
      }
      .state::before {
        width: 8px;
        height: 8px;
        content: '';
        background-color: var(--phx-ink-muted);
        border-radius: var(--phx-radius-full);
      }
      .state[data-certificate='issued']::before {
        background-color: var(--phx-success);
      }
      .state[data-certificate='pending']::before {
        background-color: var(--phx-info);
      }
      .state[data-certificate='failed']::before {
        background-color: var(--phx-danger);
      }
      .state[data-certificate='none']::before {
        background-color: var(--phx-warning);
      }
      .nocopy {
        margin-top: 14px;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppInstalledComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  readonly shown = input.required<AppShown>();
  readonly limits = input<readonly AppLimit[]>([]);
  readonly members = input<readonly StackMember[] | null>(null);
  readonly password = output<void>();

  protected readonly keys = KEYS;
  protected readonly view = computed(() => certificateView(this.shown().certificate));
  protected readonly certificate = computed<CertificateLine>(() => {
    const { kind, word, hint, until } = this.view();
    if (kind === 'issued') {
      return until === null
        ? { word: this.t(KEYS.certificateRenews), hint: null }
        : {
            word: this.i18n.t(word, { date: this.dates.format(until, DAY) }),
            hint: hint === null ? null : this.t(hint),
          };
    }
    return { word: this.t(word), hint: hint === null ? null : this.t(hint) };
  });
  protected readonly userTarget = computed<ScreenTarget>(() => ({
    screen: USER_LIST,
    params: { [SEARCH_PARAM]: this.shown().user },
  }));
  protected readonly versionNote = computed(() => versionNoteKey(this.shown().app));
  protected readonly work = computed<WorkLine[]>(() =>
    workRows(this.limits(), this.members()).map(({ service, used, limit }) => {
      const words = serviceWords(this.shown().app, service);
      return {
        service,
        name: typeof words === 'string' ? words : this.t(words.key),
        text: this.memoryText(used, limit),
      };
    }),
  );

  protected t(key: string): string {
    return this.i18n.t(key, { app: appName(this.shown().app), domain: this.shown().domain });
  }

  private memoryText(used: number | null, limit: number | null): string {
    if (used === null) {
      return NO_VALUE;
    }
    return limit === null
      ? this.i18n.t(KEYS.cardMemoryUsed, { used: sizeText(this.i18n, used) })
      : this.i18n.t(KEYS.cardMemory, {
          used: sizeText(this.i18n, used),
          limit: sizeText(this.i18n, limit),
        });
  }
}
