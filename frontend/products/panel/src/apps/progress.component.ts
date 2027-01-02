import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n, type TaskDetail } from '@globalart/keel/client';
import { SEARCH_PARAM, type ScreenTarget } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxIconComponent,
  PhxPanelComponent,
  PhxProgressBarComponent,
  PhxPropComponent,
  PhxPropListComponent,
} from '@globalart/phoenix-ui';
import { KEYS, STACK_GET, appName, stepsOf, type AppShown } from './apps';
import { AppLinkComponent } from './link.component';
import { USER_LIST } from './show';
import { FACT_STYLES, PAIR_STYLES } from './show.styles';

@Component({
  selector: 'panel-app-progress',
  imports: [
    AppLinkComponent,
    PhxBannerComponent,
    PhxIconComponent,
    PhxPanelComponent,
    PhxProgressBarComponent,
    PhxPropComponent,
    PhxPropListComponent,
  ],
  template: `
    @if (failed()) {
      <phx-banner class="failure" status="danger" [title]="t(keys.failedTitle)">
        @if (shown().error; as error) {
          <span class="reason">{{ error.text }}</span>
        }
        @if (shown().canRetry) {
          <span class="reason">{{ t(keys.failedRetryHint) }}</span>
        }
      </phx-banner>
    } @else {
      <phx-banner class="close-page" status="info" [title]="t(keys.progressClose)">
        {{ t(keys.progressCloseText) }}
      </phx-banner>
    }

    <div class="pair">
      <phx-panel [title]="t(keys.progressTitle)">
        <ol class="steps">
          @for (step of steps(); track step.id) {
            <li
              [attr.data-step]="step.id"
              [attr.data-mark]="step.mark"
              [attr.aria-current]="step.mark === 'now' ? 'step' : null"
            >
              <span class="mark" aria-hidden="true">
                @if (step.mark === 'done') {
                  <phx-icon name="check" [size]="16" />
                } @else if (step.mark === 'failed') {
                  <phx-icon name="x" [size]="16" />
                } @else {
                  {{ step.number }}
                }
              </span>
              <div class="what">
                <span class="name">{{ t(step.key) }}</span>
                @if (step.mark === 'now' && operation(); as task) {
                  @if (task.message) {
                    <span class="sub line">{{ task.message }}</span>
                  }
                  @if (task.total) {
                    <phx-progress-bar
                      [value]="task.done"
                      [max]="task.total"
                      [label]="task.message || t(step.key)"
                    />
                  }
                }
              </div>
            </li>
          }
        </ol>
      </phx-panel>

      <div class="col">
        <phx-panel class="chosen" [title]="t(keys.chosenTitle)">
          <phx-prop-list [labelWidth]="150">
            <phx-prop muted [label]="t(keys.chosenAddress)">
              <span class="val">{{ shown().domain }}</span>
            </phx-prop>
            <phx-prop muted [label]="t(keys.chosenUser)">
              <span class="val">
                <panel-app-link [target]="userTarget()">{{ shown().user }}</panel-app-link>
              </span>
            </phx-prop>
            <phx-prop muted [label]="t(keys.chosenAdmin)">
              <span class="val">{{ shown().adminLogin }}</span>
            </phx-prop>
            @if (stackTarget(); as target) {
              <phx-prop muted [label]="t(keys.chosenStack)">
                <span class="val">
                  <panel-app-link [target]="target">{{ shown().name }}</panel-app-link>
                </span>
              </phx-prop>
            }
          </phx-prop-list>
        </phx-panel>
        <phx-panel class="meanwhile" [title]="t(failed() ? keys.failedNow : keys.meanwhileTitle)">
          {{ t(failed() ? keys.failedNowText : keys.meanwhileText) }}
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
      .steps {
        margin: 0;
        padding: 0;
        list-style: none;
      }
      li {
        position: relative;
        display: grid;
        grid-template-columns: 28px minmax(0, 1fr);
        gap: 0 14px;
        padding-bottom: 22px;
      }
      li:last-child {
        padding-bottom: 4px;
      }
      li:not(:last-child)::before {
        position: absolute;
        top: 30px;
        bottom: 2px;
        left: 13px;
        width: 2px;
        content: '';
        background-color: var(--phx-line);
      }
      li[data-mark='done']:not(:last-child)::before {
        background-color: var(--phx-success);
      }
      .mark {
        display: grid;
        place-items: center;
        width: 28px;
        height: 28px;
        font-weight: 500;
        color: var(--phx-ink-muted);
        background-color: var(--phx-tonal);
        border-radius: var(--phx-radius-full);
      }
      [data-mark='done'] .mark {
        color: var(--phx-success);
        background-color: var(--phx-success-soft);
      }
      [data-mark='now'] .mark {
        color: var(--phx-ink-inverse);
        background-color: var(--phx-accent);
      }
      [data-mark='failed'] .mark {
        color: var(--phx-danger);
        background-color: var(--phx-danger-soft);
      }
      .what {
        min-width: 0;
        overflow-wrap: anywhere;
      }
      .name {
        display: block;
        padding: 4px 0;
        font-weight: 500;
      }
      [data-mark='wait'] .name {
        font-weight: 400;
        color: var(--phx-ink-muted);
      }
      .line {
        margin-bottom: 8px;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppProgressComponent {
  private readonly i18n = inject(KeelI18n);

  readonly shown = input.required<AppShown>();
  readonly operation = input<TaskDetail | null>(null);

  protected readonly keys = KEYS;
  protected readonly failed = computed(() => this.shown().state === 'failed');
  protected readonly steps = computed(() => stepsOf(this.shown()));
  protected readonly userTarget = computed<ScreenTarget>(() => ({
    screen: USER_LIST,
    params: { [SEARCH_PARAM]: this.shown().user },
  }));
  protected readonly stackTarget = computed<ScreenTarget | null>(() => {
    const id = this.shown().stack;
    return id ? { screen: STACK_GET, params: { id } } : null;
  });

  protected t(key: string): string {
    const { app, domain } = this.shown();
    return this.i18n.t(key, { app: appName(app), domain });
  }
}
