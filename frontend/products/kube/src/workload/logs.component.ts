import {
  ChangeDetectionStrategy,
  Component,
  NgZone,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
  untracked,
} from '@angular/core';
import { KeelClient, KeelDates, KeelI18n } from '@globalart/keel/client';
import { describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxCheckboxComponent,
  PhxPanelComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import {
  PhxLogViewComponent,
  type PhxLogLine,
  type PhxLogPeriod,
  type PhxLogState,
} from '@globalart/phoenix-ui/log';
import { Subject, firstValueFrom, map, startWith, type Observable } from 'rxjs';
import { injectAside } from '../shared/aside';
import { followLog, type LogPhase } from './follow-log';
import { mainContainer } from './format';
import { mergeLogs, streamLimit, tailOf, type MergedFeed } from './merge-logs';
import {
  FORBIDDEN_REASON,
  KEYS,
  LOG_BROKEN_NOTE,
  UNAUTHORIZED_REASON,
  callErrorOf,
  type LogAsk,
  type LogChoice,
  type LogPod,
  type LogSource,
} from './workload';

const HEIGHT = 440;
const ALL_PODS = '';
const MINUTE_MS = 60_000;
const SPANS: Readonly<Record<'quarter' | 'hour' | 'day', number>> = {
  quarter: 15 * MINUTE_MS,
  hour: 60 * MINUTE_MS,
  day: 24 * 60 * MINUTE_MS,
};
const REFUSING_CODES: readonly string[] = ['forbidden', 'not_found'];

interface Bounds {
  since?: string;
  until: string | null;
}

function boundsOf(period: PhxLogPeriod): Bounds {
  switch (period.kind) {
    case 'tail':
      return { until: null };
    case 'custom':
      return { since: period.from, until: period.to };
    default:
      return { since: new Date(Date.now() - SPANS[period.kind]).toISOString(), until: null };
  }
}

@Component({
  selector: 'keel-kube-logs',
  imports: [
    PhxLogViewComponent,
    PhxBannerComponent,
    PhxCheckboxComponent,
    PhxPanelComponent,
    PhxSelectComponent,
  ],
  template: `
    <phx-panel [plain]="beside">
      @if (choice(); as choice) {
        @if (
          choice.pod === null ||
          podOptions().length > 1 ||
          containerOptions().length > 1 ||
          withPrevious()
        ) {
          <div class="picks">
            @if (choice.pod === null || podOptions().length > 1) {
              <phx-select
                class="pick pod"
                [label]="t(keys.logPod)"
                [options]="podOptions()"
                [value]="choice.pod ?? allPods"
                (change)="pickPod($event)"
              />
            }
            @if (containerOptions().length > 1) {
              <phx-select
                class="pick container"
                [label]="t(keys.logContainer)"
                [options]="containerOptions()"
                [value]="choice.container"
                (change)="pickContainer($event)"
              />
            }
            @if (withPrevious()) {
              <phx-checkbox
                class="previous"
                [label]="t(keys.logPrevious)"
                [checked]="choice.previous"
                (checkedChange)="pickPrevious($event)"
              />
            }
          </div>
        }
        @if (phase() === 'refused') {
          <phx-banner class="notice refused" status="warning">
            {{ t(keys.logRefused) }}
            @if (refusedBecause(); as because) {
              <span class="why">{{ because }}</span>
            }
          </phx-banner>
        } @else if (endedBecause()) {
          <phx-banner class="notice ended" status="warning">{{ endedBecause() }}</phx-banner>
        }
        @if (partly(); as partly) {
          <p class="some">{{ partly }}</p>
        }
        @if (lines(); as lines) {
          <phx-log-view
            [lines]="lines"
            [state]="state()"
            periods
            [initialPeriod]="period()"
            [label]="(choice.pod ?? t(keys.logAll)) + ' · ' + choice.container"
            [fileName]="(choice.pod ?? name()) + '-' + choice.container + '.log'"
            [height]="height"
            [timeZone]="timeZone()"
            [locale]="locale()"
            (period)="period.set($event)"
            (retry)="retried.next()"
          />
        }
      } @else {
        <p class="none">{{ t(reason() ?? keys.logNoPod) }}</p>
      }
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .picks {
      display: flex;
      flex-wrap: wrap;
      align-items: flex-end;
      gap: 12px;
      margin-bottom: 12px;
    }
    .pick {
      width: min(100%, 320px);
    }
    .previous {
      align-items: center;
      min-height: var(--phx-control-height);
    }
    .notice {
      display: block;
      margin-bottom: 12px;
    }
    .why {
      display: block;
    }
    .some {
      margin: 0 0 12px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .none {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeLogsComponent {
  readonly source = input.required<LogSource>();
  readonly pods = input.required<readonly LogPod[]>();
  readonly choice = input.required<LogChoice | null>();
  readonly reason = input<string | null>(null);
  readonly blocked = input(false);
  readonly name = input('');
  readonly total = input(0);
  readonly finite = input(false);

  readonly chosen = output<LogChoice>();
  readonly interrupted = output<void>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly zone = inject(NgZone);
  private readonly dates = inject(KeelDates);
  private readonly limit = streamLimit();
  private readonly listed = new Subject<void>();

  protected readonly beside = injectAside() !== null;
  protected readonly keys = KEYS;
  protected readonly height = HEIGHT;
  protected readonly timeZone = computed(() => this.dates.zone());
  protected readonly locale = computed(() => this.dates.locale());
  protected readonly allPods = ALL_PODS;
  protected readonly period = signal<PhxLogPeriod>({ kind: 'tail' });
  protected readonly phase = signal<LogPhase>('live');
  protected readonly endedBecause = signal<string | null>(null);
  protected readonly refusedBecause = signal<string | null>(null);
  protected readonly retried = new Subject<void>();

  protected readonly state = computed<PhxLogState>(() => {
    const phase = this.phase();
    return phase === 'refused' ? 'broken' : phase;
  });
  private readonly scope = computed(() => {
    const pod = this.choice()?.pod;
    return pod === null ? this.pods() : this.pods().filter((candidate) => candidate.name === pod);
  });
  protected readonly podOptions = computed<PhxSelectOption<string>[]>(() => {
    const pods = this.pods().map((pod) => ({ value: pod.name, label: pod.name }));
    if (pods.length < 2 && this.choice()?.pod !== null) {
      return pods;
    }
    const hint = String(this.everyPod());
    return [{ value: ALL_PODS, label: this.i18n.t(KEYS.logAll), hint }, ...pods];
  });
  protected readonly containerOptions = computed<PhxSelectOption<string>[]>(() => {
    const names = this.scope().flatMap((pod) => pod.containers.map((container) => container.name));
    return [...new Set(names)].map((name) => ({ value: name, label: name }));
  });
  protected readonly withPrevious = computed(() => {
    const choice = this.choice();
    return (
      choice !== null && (choice.previous || this.holding({ ...choice, previous: true }).length > 0)
    );
  });
  protected readonly partly = computed(() => {
    const choice = this.choice();
    if (choice === null || choice.pod !== null) {
      return null;
    }
    const held = this.holding(choice).length;
    const shown = Math.min(held, this.limit);
    const total = this.everyPod();
    return held > shown || total > this.pods().length
      ? this.i18n.t(KEYS.logSome, { shown, total })
      : null;
  });

  private readonly asked = computed(() => {
    const choice = this.choice();
    return choice === null
      ? null
      : JSON.stringify([
          this.source().func,
          this.source().id,
          choice.pod,
          choice.container,
          choice.previous,
          this.period(),
        ]);
  });

  protected readonly lines = computed<Observable<PhxLogLine | readonly PhxLogLine[]> | null>(() => {
    if (this.asked() === null) {
      return null;
    }
    return untracked(() => {
      const choice = this.choice();
      if (choice === null) {
        return null;
      }
      return choice.pod === null ? this.merged(choice) : this.single(choice, choice.pod);
    });
  });

  constructor() {
    effect(() => {
      this.pods();
      untracked(() => this.listed.next());
    });
  }

  protected pickPod(value: unknown): void {
    const choice = this.choice();
    if (value === ALL_PODS && choice !== null) {
      this.chosen.emit({ pod: null, container: choice.container, previous: false });
      return;
    }
    const pod = this.pods().find((candidate) => candidate.name === value);
    const container = pod === undefined ? undefined : mainContainer(pod);
    if (pod !== undefined && container !== undefined) {
      this.chosen.emit({ pod: pod.name, container: container.name, previous: false });
    }
  }

  protected pickContainer(value: unknown): void {
    const choice = this.choice();
    if (choice !== null && typeof value === 'string') {
      this.chosen.emit({ ...choice, container: value, previous: false });
    }
  }

  protected pickPrevious(previous: boolean): void {
    const choice = this.choice();
    if (choice !== null) {
      this.chosen.emit({ ...choice, previous });
    }
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private everyPod(): number {
    return Math.max(this.total(), this.pods().length);
  }

  private holding(choice: LogChoice): string[] {
    return this.pods()
      .filter(
        (pod) =>
          (choice.pod === null || pod.name === choice.pod) &&
          pod.containers.some(
            (container) =>
              container.name === choice.container && (!choice.previous || container.restarts > 0),
          ),
      )
      .map((pod) => pod.name);
  }

  private single(choice: LogChoice, pod: string): Observable<PhxLogLine> {
    const follow = this.follower(false);
    return follow(
      { ...choice, pod },
      1,
    )({
      note: (text) => this.zone.run(() => this.endedBecause.set(text)),
      phase: (phase) =>
        this.zone.run(() => {
          this.phase.set(phase);
          if (phase === 'broken' || phase === 'waiting') {
            this.interrupted.emit();
          }
        }),
    });
  }

  private merged(choice: LogChoice): Observable<readonly PhxLogLine[]> {
    const follow = this.follower(true);
    const { container, previous } = choice;
    const pods$ = this.listed.pipe(
      startWith(undefined),
      map(() => this.holding(choice)),
    );
    return mergeLogs(pods$, (pod, streams) => follow({ pod, container, previous }, streams), {
      limit: this.limit,
      state: ({ phase, note }) =>
        this.zone.run(() => {
          this.phase.set(phase);
          this.endedBecause.set(note);
        }),
      interrupted: () => this.zone.run(() => this.interrupted.emit()),
    });
  }

  private follower(patient: boolean): (ask: LogAsk, streams: number) => MergedFeed {
    const source = this.source();
    const { since, until } = boundsOf(this.period());
    return (ask, streams) => (report) =>
      followLog(
        { previous: ask.previous, until, patient: patient && !ask.previous && until === null },
        {
          retried: this.retried,
          note: (text) => report.note(text),
          open: (resumed) => {
            const from = resumed ?? since ?? null;
            const params = source.params(ask, from, tailOf(streams, from));
            return this.client.stream(source.func, params);
          },
          allowed: () => this.allowed(source.func),
          refusal: (note) =>
            [FORBIDDEN_REASON, UNAUTHORIZED_REASON].some(
              (reason) => note === this.i18n.t(LOG_BROKEN_NOTE, { reason: this.i18n.t(reason) }),
            ),
          phase: (phase) => report.phase(phase),
          lasting: () => this.running(ask),
        },
      );
  }

  private running({ pod, container }: LogAsk): boolean {
    const finite = untracked(this.finite);
    return untracked(this.pods).some(
      (candidate) =>
        candidate.name === pod &&
        candidate.containers.some(
          (found) =>
            found.name === container && (found.state !== 'ended' || (!found.init && !finite)),
        ),
    );
  }

  private async allowed(func: string): Promise<boolean> {
    this.refusedBecause.set(null);
    try {
      await firstValueFrom(this.client.descriptor(func));
    } catch (error) {
      const refusal = callErrorOf(error);
      if (REFUSING_CODES.includes(refusal.code)) {
        this.refusedBecause.set(describeError(this.i18n, refusal));
        return false;
      }
    }
    const reason = this.reason();
    if (!this.blocked()) {
      return true;
    }
    this.refusedBecause.set(reason === null ? null : this.i18n.t(reason));
    return false;
  }
}
