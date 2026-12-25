import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { toObservable, toSignal } from '@angular/core/rxjs-interop';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent, PhxNumberFieldComponent } from '@globalart/phoenix-ui';
import { startWith, switchMap } from 'rxjs';
import { KubeCardComponent } from './card.component';
import { KubeEventsComponent } from './events.component';
import {
  duration,
  moment,
  shownAddress,
  specRows,
  wrongOf,
  type PodState,
  type SpecRow,
} from './format';
import { KubePodsComponent } from './pods.component';
import {
  KEYS,
  REPLICAS_MAX,
  type LogChoice,
  type ManagerView,
  type PodView,
  type WorkloadPage,
} from './workload';

const PODS_SHOWN = 10;

interface SourceRow {
  id: string;
  label: string;
  text: string;
  tone: PodState['tone'] | null;
}

let fields = 0;

@Component({
  selector: 'keel-kube-overview',
  imports: [
    ReactiveFormsModule,
    KubeCardComponent,
    KubeEventsComponent,
    KubePodsComponent,
    PhxButtonComponent,
    PhxNumberFieldComponent,
  ],
  template: `
    <div class="columns">
      @if (page().live || wrong()) {
        <div class="column">
          @if (wrong(); as wrong) {
            <keel-kube-card class="wrong" [heading]="t(keys.wrong)">
              <p class="sentence">
                {{ wrong.before }}<strong>{{ wrong.pod }}</strong
                >{{ wrong.after }}
              </p>
              @if (wrong.detail) {
                <p class="detail">{{ wrong.detail }}</p>
              }
              @if (wrong.hint) {
                <p class="muted">{{ wrong.hint }}</p>
              }
              @if (wrong.logs; as logs) {
                <button
                  phxButton="primary"
                  type="button"
                  icon="history"
                  class="open-logs"
                  (click)="logsOpened.emit(logs)"
                >
                  {{ t(keys.openLogs) }}
                </button>
              }
            </keel-kube-card>
          }
          @if (page().live) {
            <keel-kube-card class="pods" [heading]="t(keys.pods)">
              @if (page().podsReason; as reason) {
                <p class="unread">{{ unread(reason) }}</p>
              } @else {
                <keel-kube-pods
                  [pods]="pods()"
                  [withMemory]="page().usageReason === null"
                  (opened)="podOpened.emit($event)"
                />
                @if (page().usageReason; as reason) {
                  <p class="muted">{{ t(keys.memory) }}: {{ unread(reason) }}</p>
                }
                <button type="button" class="link open-pods" (click)="allPods.emit()">
                  {{ t(keys.openPods) }}
                </button>
              }
            </keel-kube-card>
            <keel-kube-card class="events" [heading]="t(keys.events)">
              @if (page().eventsReason; as reason) {
                <p class="unread">{{ unread(reason) }}</p>
              }
              @if (!page().eventsReason || page().events.length) {
                <keel-kube-events [events]="page().events" [workload]="page().name" />
              }
            </keel-kube-card>
          }
        </div>
      }
      <div class="column">
        @if (scalable()) {
          <keel-kube-card class="scale" [heading]="t(keys.replicas)">
            <div class="set">
              <label class="hidden" [for]="field">{{ t(keys.replicas) }}</label>
              <phx-number-field
                class="replicas"
                [id]="field"
                [min]="0"
                [max]="max"
                [formControl]="replicas()"
              />
              <button
                phxButton
                type="button"
                class="apply"
                [loading]="scaling()"
                [disabled]="!changed() || busy() || !page().live"
                (click)="scaled.emit()"
              >
                {{ t(keys.set) }}
              </button>
            </div>
            @if (setBack(); as note) {
              <p class="muted back-note">{{ note }}</p>
            }
          </keel-kube-card>
        }
        @if (spec().length || page().specReason) {
          <keel-kube-card class="spec" [heading]="t(keys.workload)">
            @if (page().specReason; as reason) {
              <p class="unread">{{ unread(reason) }}</p>
            }
            <dl class="facts">
              @for (row of spec(); track row.id) {
                <dt>{{ row.label }}</dt>
                <dd [attr.data-row]="row.id">
                  @for (line of row.lines; track $index) {
                    <span>{{ line }}</span>
                  }
                </dd>
              }
            </dl>
          </keel-kube-card>
        }
        @if (source(); as source) {
          <keel-kube-card class="source" [heading]="source.title">
            <dl class="facts">
              @for (row of source.rows; track row.id) {
                <dt>{{ row.label }}</dt>
                <dd [attr.data-row]="row.id">
                  <span [class.state]="row.tone" [attr.data-tone]="row.tone">{{ row.text }}</span>
                </dd>
              }
            </dl>
          </keel-kube-card>
        }
      </div>
    </div>
  `,
  styles: `
    :host {
      display: block;
      container: kube-overview / inline-size;
    }
    .columns {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      align-items: start;
    }
    .column {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    .column:only-child {
      grid-column: 1 / -1;
    }
    strong {
      font-weight: 600;
    }
    .muted,
    .unread {
      color: var(--phx-ink-muted);
    }
    .detail {
      font-family: var(--phx-font-mono);
    }
    .set {
      display: flex;
      align-items: center;
      gap: 12px;
    }
    .replicas {
      width: 220px;
    }
    .hidden {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
    }
    .facts {
      display: grid;
      align-self: stretch;
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
      margin: 0;
    }
    .facts dt,
    .facts dd {
      display: flex;
      flex-direction: column;
      margin: 0;
      padding: 10px 12px 10px 0;
      border-bottom: 1px solid var(--phx-line);
    }
    .facts dt {
      color: var(--phx-ink-muted);
    }
    .facts dt:last-of-type,
    .facts dd:last-of-type {
      border-bottom: 0;
    }
    .state::before {
      display: inline-block;
      width: 8px;
      height: 8px;
      margin-right: 8px;
      content: '';
      border-radius: var(--phx-radius-full);
    }
    .state[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .state[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .link {
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      cursor: pointer;
      background: none;
      border: 0;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
    }
    @container kube-overview (max-width: 760px) {
      .columns {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeOverviewComponent {
  readonly page = input.required<WorkloadPage>();
  readonly replicas = input.required<FormControl<number | null>>();
  readonly scaling = input(false);
  readonly busy = input(false);

  readonly logsOpened = output<LogChoice>();
  readonly podOpened = output<PodView>();
  readonly allPods = output<void>();
  readonly scaled = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly entered = toSignal(
    toObservable(this.replicas).pipe(
      switchMap((control) => control.valueChanges.pipe(startWith(control.value))),
    ),
    { initialValue: null },
  );

  protected readonly keys = KEYS;
  protected readonly max = REPLICAS_MAX;
  protected readonly field = `keel-kube-replicas-${++fields}`;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly pods = computed(() => this.page().pods.slice(0, PODS_SHOWN));
  protected readonly wrong = computed(() => wrongOf(this.page(), this.dates, this.translate));
  protected readonly spec = computed<SpecRow[]>(() =>
    specRows(this.page(), this.dates, this.translate),
  );
  protected readonly scalable = computed(
    () => this.page().actions.includes('scale') && this.page().replicas !== null,
  );
  protected readonly changed = computed(() => {
    const value = this.entered();
    return (
      value !== null &&
      Number.isInteger(value) &&
      value >= 0 &&
      value <= REPLICAS_MAX &&
      value !== this.page().replicas
    );
  });
  protected readonly setBack = computed(() => {
    const { manager, replicas } = this.page();
    if (manager === null) {
      return null;
    }
    const params = { manager: this.managerName(manager), replicas };
    return manager.intervalSeconds
      ? this.i18n.t(KEYS.setBackWithin, {
          ...params,
          interval: duration(manager.intervalSeconds, this.translate),
        })
      : this.i18n.t(KEYS.setBack, params);
  });
  protected readonly source = computed(() => {
    const manager = this.page().manager;
    if (manager === null) {
      return null;
    }
    const rows: SourceRow[] = [];
    const add = (
      id: string,
      label: string,
      text: string | null,
      tone: PodState['tone'] | null = null,
    ): void => {
      if (text !== null && text !== '') {
        rows.push({ id, label: this.i18n.t(label), text, tone });
      }
    };
    add('source', KEYS.source, manager.address === null ? null : shownAddress(manager.address));
    add('file', KEYS.file, manager.path);
    add(
      'lastCheck',
      KEYS.lastCheck,
      this.lastCheck(manager),
      manager.ready === null ? null : manager.ready ? 'success' : 'danger',
    );
    add(
      'nextCheck',
      KEYS.nextCheck,
      manager.nextCheckAt === null ? null : moment(manager.nextCheckAt, this.dates),
    );
    return rows.length === 0
      ? null
      : { title: this.i18n.t(KEYS.managedBy, { manager: this.managerName(manager) }), rows };
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected unread(reason: string): string {
    return this.i18n.t(KEYS.unread, { reason: this.i18n.t(reason) });
  }

  private managerName(manager: ManagerView): string {
    return this.i18n.t(`kube.workload.manager.${manager.tool}`);
  }

  private lastCheck(manager: ManagerView): string | null {
    if (manager.checkedAt === null) {
      return null;
    }
    const time = moment(manager.checkedAt, this.dates);
    if (manager.ready === null) {
      return time;
    }
    return this.i18n.t(manager.ready ? KEYS.noDifferences : KEYS.notApplied, { time });
  }
}
