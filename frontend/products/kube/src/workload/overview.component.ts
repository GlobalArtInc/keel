import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { toObservable, toSignal } from '@angular/core/rxjs-interop';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxIconComponent,
  PhxNumberFieldComponent,
} from '@globalart/phoenix-ui';
import { startWith, switchMap } from 'rxjs';
import { injectAside } from '../shared/aside';
import { KubeCardComponent } from '../shared/card.component';
import { KubeEventsComponent } from './events.component';
import {
  duration,
  gitLink,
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
  link: string | null;
}

let fields = 0;

@Component({
  selector: 'keel-kube-overview',
  imports: [
    ReactiveFormsModule,
    KubeCardComponent,
    KubeEventsComponent,
    KubePodsComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxClipboardComponent,
    PhxIconComponent,
    PhxNumberFieldComponent,
  ],
  template: `
    <div class="columns" [class.sided]="beside">
      @if (page().live || wrong()) {
        <div class="column main">
          @if (wrong(); as wrong) {
            <phx-banner class="wrong" status="danger" [title]="wrong.sentence">
              @if (wrong.hint) {
                <p>{{ wrong.hint }}</p>
              }
              @if (wrong.detail) {
                <p class="detail">{{ wrong.detail }}</p>
              }
              @if (wrong.logs; as logs) {
                <button
                  phxBannerActions
                  phxButton
                  type="button"
                  icon="file-text"
                  class="open-logs"
                  (click)="logsOpened.emit(logs)"
                >
                  {{ t(keys.openLogs) }}
                </button>
              }
            </phx-banner>
          }
          @if (page().live) {
            <keel-kube-card class="pods" [heading]="t(keys.pods)">
              @if (scalable()) {
                <div phxPanelActions class="scale">
                  <label class="caption" [for]="field">{{ t(keys.replicas) }}</label>
                  <phx-number-field
                    class="replicas"
                    [id]="field"
                    [min]="0"
                    [max]="max"
                    [formControl]="replicas()"
                    (keydown.enter)="submit($event)"
                  />
                  @if (changed()) {
                    <button
                      phxButton
                      type="button"
                      class="apply"
                      [loading]="scaling()"
                      [disabled]="busy()"
                      (click)="scaled.emit()"
                    >
                      {{ t(keys.set) }}
                    </button>
                  }
                </div>
              }
              @if (changed() && setBack(); as note) {
                <p class="muted back-note">{{ note }}</p>
              }
              @if (page().podsReason; as reason) {
                <p class="unread">{{ unread(reason) }}</p>
              } @else {
                <keel-kube-pods
                  [pods]="pods()"
                  [resources]="page().resources"
                  [withUsage]="page().usageReason === null"
                  (opened)="podOpened.emit($event)"
                />
                @if (page().usageReason; as reason) {
                  <p class="muted">{{ t(keys.memory) }}: {{ unread(reason) }}</p>
                }
                @if (page().podsTotal > pods().length) {
                  <p class="muted more-pods">
                    {{ shownOfTotal() }}
                    <button type="button" class="link open-pods" (click)="allPods.emit()">
                      {{ t(keys.openPods) }}
                    </button>
                  </p>
                }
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
      @if (spec().length || page().specReason || managed()) {
        <div class="column side">
          @if (spec().length || page().specReason) {
            <keel-kube-card class="spec" [heading]="t(keys.settings)">
              @if (page().specReason; as reason) {
                <p class="unread">{{ unread(reason) }}</p>
              }
              <dl class="facts">
                @for (row of spec(); track row.id) {
                  <div>
                    <dt>{{ row.label }}</dt>
                    <dd [attr.data-row]="row.id">
                      @for (line of row.lines; track $index) {
                        <span class="line">
                          <span>{{ line.text }}</span>
                          @if (line.copy; as copy) {
                            <phx-clipboard [text]="copy" />
                          }
                        </span>
                      }
                      @if (row.note; as note) {
                        <span class="muted">{{ note }}</span>
                      }
                    </dd>
                  </div>
                }
              </dl>
            </keel-kube-card>
          }
          @if (managed(); as managed) {
            <keel-kube-card class="source" [heading]="managed.title">
              <p class="undone">
                <phx-icon name="triangle-alert" color="warning" [size]="16" />
                <span>{{ managed.text }}</span>
              </p>
              @if (managed.rows.length) {
                <dl class="facts">
                  @for (row of managed.rows; track row.id) {
                    <div>
                      <dt>{{ row.label }}</dt>
                      <dd [attr.data-row]="row.id">
                        @if (row.link; as link) {
                          <a
                            class="link open-git"
                            target="_blank"
                            rel="noopener noreferrer"
                            [href]="link"
                          >
                            {{ row.text }}
                            <phx-icon name="external-link" [size]="16" />
                          </a>
                        } @else {
                          <span [class.state]="row.tone" [attr.data-tone]="row.tone">
                            {{ row.text }}
                          </span>
                        }
                      </dd>
                    </div>
                  }
                </dl>
              }
            </keel-kube-card>
          }
        </div>
      }
    </div>
  `,
  styles: `
    :host {
      display: block;
      container: kube-overview / inline-size;
    }
    p {
      margin: 0;
    }
    .columns {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 16px;
      align-items: start;
    }
    .column {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    .sided {
      gap: 24px;
      padding-top: 24px;
    }
    .sided .column {
      gap: 24px;
    }
    @container kube-overview (min-width: 960px) {
      .columns {
        grid-template-columns: minmax(0, 1fr) 352px;
      }
      .column:only-child {
        grid-column: 1 / -1;
      }
      .scale {
        margin-block: -7px;
      }
      .sided {
        column-gap: 0;
        align-items: stretch;
        padding-top: 0;
      }
      .sided .column {
        padding-top: 24px;
      }
      .sided .main:not(:only-child) {
        padding-right: 24px;
      }
      .sided .main + .side {
        padding-left: 24px;
        border-left: 1px solid var(--phx-line);
      }
    }
    .muted,
    .unread {
      color: var(--phx-ink-muted);
    }
    .detail {
      font-family: var(--phx-font-mono);
    }
    .scale {
      display: flex;
      flex-wrap: wrap;
      gap: 8px 12px;
      align-items: center;
      justify-content: flex-end;
    }
    .caption {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .replicas {
      width: 120px;
    }
    .line {
      display: flex;
      gap: 4px;
      align-items: center;
      min-width: 0;
      overflow-wrap: anywhere;
    }
    .undone {
      display: flex;
      gap: 8px;
      color: var(--phx-ink-muted);
    }
    .undone phx-icon {
      flex: none;
      margin-top: 2px;
    }
    .link {
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      cursor: pointer;
      background: none;
      border: 0;
    }
    a.open-git {
      display: inline-flex;
      gap: 6px;
      align-items: center;
      align-self: flex-start;
      text-decoration: none;
      overflow-wrap: anywhere;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
    }
  `,
  styleUrl: '../shared/facts.css',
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

  protected readonly beside = injectAside() !== null;
  protected readonly keys = KEYS;
  protected readonly max = REPLICAS_MAX;
  protected readonly field = `keel-kube-replicas-${++fields}`;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly pods = computed(() => this.page().pods.slice(0, PODS_SHOWN));
  protected readonly shownOfTotal = computed(() =>
    this.i18n.t(KEYS.podsShown, { shown: this.pods().length, total: this.page().podsTotal }),
  );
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
  protected readonly managed = computed(() => {
    const { manager, managerReason } = this.page();
    if (manager === null) {
      return null;
    }
    const rows: SourceRow[] = [];
    const add = (
      id: string,
      label: string,
      text: string | null,
      tone: PodState['tone'] | null = null,
      link: string | null = null,
    ): void => {
      if (text !== null && text !== '') {
        rows.push({ id, label: this.i18n.t(label), text, tone, link });
      }
    };
    add(
      'source',
      KEYS.source,
      manager.address === null ? null : shownAddress(manager.address),
      null,
      gitLink(manager.address),
    );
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
    return {
      title: this.i18n.t(KEYS.managedBy, { manager: this.managerName(manager) }),
      text: this.warning(manager, managerReason),
      rows,
    };
  });

  protected submit(event: Event): void {
    const typed = event.target instanceof HTMLInputElement;
    if (typed && this.changed() && !this.busy() && this.page().live) {
      this.scaled.emit();
    }
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected unread(reason: string): string {
    return this.i18n.t(KEYS.unread, { reason: this.i18n.t(reason) });
  }

  private managerName(manager: ManagerView): string {
    return this.i18n.t(`kube.workload.manager.${manager.tool}`);
  }

  private warning(manager: ManagerView, unreadReason: string | null): string {
    if (unreadReason !== null) {
      return this.i18n.t(KEYS.sourceUnread, { reason: this.i18n.t(unreadReason) });
    }
    const undone = manager.intervalSeconds
      ? this.i18n.t(KEYS.undoesWithin, {
          interval: duration(manager.intervalSeconds, this.translate),
        })
      : this.i18n.t(KEYS.undoes);
    const keep = manager.path
      ? this.i18n.t(KEYS.keepPath, { path: manager.path })
      : this.i18n.t(KEYS.keep);
    return `${undone} ${keep}`;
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
