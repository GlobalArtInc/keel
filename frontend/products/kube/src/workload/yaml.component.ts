import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { ReactiveFormsModule } from '@angular/forms';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { RETRY_KEY, describeError } from '@globalart/keel/renderer';
import type { CallError } from '@globalart/keel/meta';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { PhxDiffComponent } from '@globalart/phoenix-ui/diff';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { injectAside } from '../shared/aside';
import { KubeCardComponent } from '../shared/card.component';
import { riskText } from '../shared/risks';
import { moment } from './format';
import { KEYS, LOST_ERROR } from './workload';
import { YAML_KEYS, gitLines, podsText, unseen, type YamlManager } from './yaml';
import { KubeYamlStore } from './yaml.store';

const EDITOR_HEIGHT = 520;

@Component({
  selector: 'keel-kube-yaml',
  imports: [
    ReactiveFormsModule,
    PhxDiffComponent,
    KubeCardComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxCodeEditorComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (store.problem(); as problem) {
      @if (problem.kind === 'lost') {
        <phx-banner class="yaml-lost" status="warning" role="alert">{{ t(lostKey) }}</phx-banner>
      } @else {
        <phx-banner class="yaml-failed" status="danger" role="alert">
          {{ describe(problem.error) }}
          @if (problem.error.key === store.changedError) {
            <button
              phxBannerActions
              phxButton
              type="button"
              class="open-fresh"
              (click)="store.reopen()"
            >
              {{ t(keys.openFresh) }}
            </button>
          }
        </phx-banner>
      }
    }
    @if (managedBy()) {
      <phx-banner class="yaml-managed" status="warning">
        <strong>{{ managedTitle() }}</strong> {{ managedText() }}
        @if (lines(); as lines) {
          <button
            phxBannerActions
            phxButton
            type="button"
            icon="copy"
            class="copy-lines"
            (click)="store.copy(lines)"
          >
            {{ t(keys.copyLines) }}
          </button>
        }
      </phx-banner>
    }

    @if (store.opened()) {
      @if (store.failure(); as error) {
        <phx-banner class="yaml-unread" status="warning">{{ describe(error) }}</phx-banner>
      }
      @for (warning of warnings(); track warning.key) {
        <phx-banner class="unseen" status="warning">{{ t(warning.key, warning) }}</phx-banner>
      }
      @if (store.checked()?.unchanged) {
        <phx-banner class="unchanged" status="info">{{ t(keys.nothing) }}</phx-banner>
      }
      <div class="columns" [class.compared]="compared()">
        <keel-kube-card [heading]="t(keys.title)">
          <div class="editor" [hidden]="compared() !== null">
            <phx-code-editor
              language="yaml"
              [label]="t(keys.title)"
              [height]="height"
              [readonly]="locked()"
              [formControl]="store.editor"
            />
          </div>
          @if (compared(); as result) {
            <phx-diff [before]="result.before" [after]="result.after" [label]="t(keys.title)" />
          }
        </keel-kube-card>
        @if (compared(); as result) {
          <div class="side">
            <keel-kube-card class="changes" [heading]="t(keys.changes)">
              <div class="table">
                <table>
                  <thead>
                    <tr>
                      <th>{{ t(keys.field) }}</th>
                      <th>{{ t(keys.now) }}</th>
                      <th>{{ t(keys.after) }}</th>
                    </tr>
                  </thead>
                  <tbody>
                    @for (change of result.changes; track $index) {
                      <tr>
                        <td>
                          {{ change.path }}
                          @if (change.others.length > 0) {
                            <span class="others">
                              {{ t(keys.others, { names: change.others.join(', ') }) }}
                            </span>
                          }
                        </td>
                        <td>
                          <span class="value">{{ change.before ?? '—' }}</span>
                        </td>
                        <td>
                          <span class="value">{{ change.after ?? '—' }}</span>
                        </td>
                      </tr>
                    }
                  </tbody>
                </table>
              </div>
              @if (result.changesTotal > result.changes.length) {
                <p class="more">
                  {{ t(keys.shown, { shown: result.changes.length, total: result.changesTotal }) }}
                </p>
              }
              <dl>
                @if (pods(); as pods) {
                  <dt>{{ t(keys.pods) }}</dt>
                  <dd class="pods">{{ pods }}</dd>
                }
                <dt>{{ t(keys.checked) }}</dt>
                <dd class="accepted">{{ accepted() }}</dd>
              </dl>
            </keel-kube-card>
            <keel-kube-card class="apply" [heading]="t(keys.apply)">
              @if (risks().length > 0) {
                <ul class="risks">
                  @for (risk of risks(); track $index) {
                    <li>{{ risk }}</li>
                  }
                </ul>
                <phx-checkbox
                  class="agree"
                  [label]="t(keys.agree)"
                  [checked]="store.agreed()"
                  (checkedChange)="store.agreed.set($event)"
                />
              }
              @if (managedBy(); as manager) {
                <phx-checkbox
                  class="anyway"
                  [label]="t(keys.anyway, { manager })"
                  [checked]="store.anyway()"
                  (checkedChange)="store.anyway.set($event)"
                />
              }
              <div class="buttons">
                <button
                  phxButton="primary"
                  type="button"
                  class="apply-change"
                  [loading]="store.applying()"
                  [disabled]="!store.applicable(managedBy() !== null)"
                  (click)="store.apply(managedBy() !== null)"
                >
                  {{ t(keys.apply) }}
                </button>
                <button
                  phxButton
                  type="button"
                  class="cancel"
                  [disabled]="store.applying()"
                  (click)="store.cancel()"
                >
                  {{ t(keys.cancel) }}
                </button>
              </div>
            </keel-kube-card>
          </div>
        }
      </div>
    } @else {
      <phx-panel [plain]="beside">
        @if (store.failure(); as error) {
          <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="store.load()" />
        } @else {
          <div class="loading"><phx-loader [size]="24" /></div>
        }
      </phx-panel>
    }
  `,
  styleUrl: './yaml.component.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeYamlComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  protected readonly store = inject(KubeYamlStore);

  readonly name = input.required<string>();
  readonly manager = input<YamlManager | null>(null);
  readonly locked = input(false);

  protected readonly beside = injectAside() !== null;
  protected readonly keys = YAML_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly lostKey = LOST_ERROR;
  protected readonly height = EDITOR_HEIGHT;

  protected readonly compared = computed(() => {
    const checked = this.store.checked();
    return checked === null || checked.unchanged ? null : checked;
  });
  protected readonly managedBy = computed(() => {
    if (this.locked()) {
      return null;
    }
    const manager = this.manager();
    return manager === null
      ? this.store.found()
      : this.i18n.t(`kube.workload.manager.${manager.tool}`);
  });
  protected readonly managedTitle = computed(() =>
    this.i18n.t(KEYS.manages, { manager: this.managedBy(), name: this.name() }),
  );
  protected readonly managedText = computed(() => {
    const path = this.manager()?.path;
    const keep = path ? this.i18n.t(YAML_KEYS.keepPath, { path }) : this.i18n.t(YAML_KEYS.keep);
    return `${this.i18n.t(YAML_KEYS.undone)} ${keep}`;
  });
  protected readonly lines = computed(() => {
    const compared = this.compared();
    return compared === null ? null : gitLines(compared.before, compared.after, compared.changes);
  });
  protected readonly warnings = computed(() => {
    const typed = { key: YAML_KEYS.unseen, ...unseen(this.store.text()) };
    if (typed.count > 0) {
      return [typed];
    }
    const result = { key: YAML_KEYS.unseenAfter, ...unseen(this.compared()?.after ?? '') };
    return result.count > 0 ? [result] : [];
  });
  protected readonly risks = computed(() =>
    (this.compared()?.risks ?? []).map((risk) =>
      riskText(risk, (key, params) => this.i18n.t(key, params)),
    ),
  );
  protected readonly pods = computed(() => {
    const pods = this.compared()?.pods;
    return pods ? podsText(pods, (key, params) => this.i18n.t(key, params)) : null;
  });
  protected readonly accepted = computed(() => {
    const compared = this.compared();
    return compared === null
      ? ''
      : this.i18n.t(YAML_KEYS.accepted, { time: moment(compared.checkedAt, this.dates) });
  });

  constructor() {
    this.store.open();
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }
}
