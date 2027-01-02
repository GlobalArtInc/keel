import {
  ChangeDetectionStrategy,
  Component,
  booleanAttribute,
  computed,
  inject,
  input,
  output,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { usableZone } from '@globalart/keel/renderer';
import {
  PhxAgeComponent,
  PhxIconButtonComponent,
  PhxProgressBarComponent,
  type PhxAgeFormat,
} from '@globalart/phoenix-ui';
import { AUTOSCALING_KEYS } from '../autoscaling/autoscaling';
import { ageText } from '../object/format';
import { memoryLimitOf, memoryUse, podState, rounded } from './format';
import { KEYS, type PodView, type ResourcesView } from './workload';

const NOTHING = '—';

@Component({
  selector: 'keel-kube-pods',
  imports: [PhxAgeComponent, PhxIconButtonComponent, PhxProgressBarComponent],
  template: `
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.pod) }}</th>
            <th scope="col">{{ t(keys.state) }}</th>
            <th scope="col" class="wide">{{ t(keys.node) }}</th>
            <th scope="col" class="number wide">{{ t(keys.age) }}</th>
            @if (withUsage()) {
              <th scope="col" class="number wide">{{ t(keys.cpu) }}</th>
              <th scope="col" class="memory">{{ t(keys.memory) }}</th>
            }
            <th scope="col" class="number restarts">{{ t(keys.restarts) }}</th>
            @if (removable()) {
              <td></td>
            }
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row.pod.uid) {
            <tr [attr.data-pod]="row.pod.name">
              <td>
                <button type="button" class="link" (click)="opened.emit(row.pod)">
                  {{ row.pod.name }}
                </button>
                <span class="place">
                  @if (row.pod.node; as node) {
                    <span>{{ node }}</span>
                  }
                  @if (row.pod.createdAt; as createdAt) {
                    <phx-age
                      [value]="createdAt"
                      [format]="ageFormat"
                      [fullFormat]="fullFormat()"
                      [locale]="locale()"
                    />
                  }
                </span>
              </td>
              <td class="status">
                <span class="state" [attr.data-tone]="row.state.tone">{{ row.state.text }}</span>
              </td>
              <td class="wide">{{ row.pod.node }}</td>
              <td class="number wide age">
                @if (row.pod.createdAt; as createdAt) {
                  <phx-age
                    [value]="createdAt"
                    [format]="ageFormat"
                    [fullFormat]="fullFormat()"
                    [locale]="locale()"
                  />
                } @else {
                  {{ nothing }}
                }
              </td>
              @if (withUsage()) {
                <td class="number wide cpu">{{ row.cpu }}</td>
                <td class="memory">
                  @if (row.memory; as memory) {
                    <span class="usage">
                      @if (memory.limit !== null) {
                        <phx-progress-bar
                          class="meter"
                          [value]="memory.used"
                          [max]="memory.limit"
                          [color]="memory.color"
                          [label]="t(keys.memory)"
                        />
                      }
                      <span class="amount">{{ memory.text }}</span>
                    </span>
                  } @else {
                    {{ nothing }}
                  }
                </td>
              }
              <td class="number restarts" [class.sick]="row.sick">{{ row.pod.restarts }}</td>
              @if (removable()) {
                <td class="number">
                  <button
                    phxIconButton="tonal"
                    type="button"
                    icon="trash-2"
                    class="remove"
                    [label]="t(keys.deletePod, { pod: row.pod.name })"
                    [title]="t(keys.deletePod, { pod: row.pod.name })"
                    [disabled]="busy()"
                    (click)="removed.emit(row.pod)"
                  ></button>
                </td>
              }
            </tr>
          }
        </tbody>
      </table>
    } @else {
      <p class="none">{{ t(keys.noPods) }}</p>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    tbody td {
      vertical-align: middle;
    }
    .status,
    .age {
      white-space: nowrap;
    }
    .number {
      font-variant-numeric: tabular-nums;
    }
    .place {
      display: none;
      color: var(--phx-ink-muted);
    }
    .place > * + *::before {
      margin: 0 6px;
      content: '·';
    }
    .usage {
      display: flex;
      gap: 12px;
      align-items: center;
      font-variant-numeric: tabular-nums;
      white-space: nowrap;
    }
    .meter {
      flex: none;
      width: 56px;
      --phx-progress-height: 6px;
    }
    .restarts.sick {
      color: var(--phx-danger);
    }
    @container (min-width: 760px) {
      .memory {
        padding-left: 12px;
      }
    }
    @container (max-width: 759.98px) {
      .wide {
        display: none;
      }
      .place {
        display: block;
      }
    }
    @container (max-width: 419.98px) {
      .meter,
      .restarts {
        display: none;
      }
      .memory:nth-last-child(2) {
        padding-right: 0;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePodsComponent {
  readonly pods = input.required<readonly PodView[]>();
  readonly resources = input.required<readonly ResourcesView[]>();
  readonly withUsage = input(true, { transform: booleanAttribute });
  readonly removable = input(false, { transform: booleanAttribute });
  readonly busy = input(false, { transform: booleanAttribute });

  readonly opened = output<PodView>();
  readonly removed = output<PodView>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly nothing = NOTHING;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly locale = computed(() => this.dates.locale());
  protected readonly fullFormat = computed<Intl.DateTimeFormatOptions>(() => ({
    dateStyle: 'medium',
    timeStyle: 'medium',
    timeZone: usableZone(this.dates.zone()),
  }));
  protected readonly ageFormat: PhxAgeFormat = (then, now) =>
    ageText(new Date(then).toISOString(), now, this.translate, AUTOSCALING_KEYS);

  protected readonly rows = computed(() => {
    const locale = this.dates.locale();
    const limit = memoryLimitOf(this.resources());
    return this.pods().map((pod) => ({
      pod,
      state: podState(pod, this.translate),
      cpu: pod.cpu === null ? NOTHING : rounded(pod.cpu, 3, locale),
      memory: pod.memory === null ? null : memoryUse(pod.memory, limit, locale, this.translate),
      sick: pod.trouble !== null && pod.restarts > 0,
    }));
  });

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
