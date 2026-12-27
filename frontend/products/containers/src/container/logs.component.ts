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
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  KeelLogComponent,
  type KeelLogFilter,
  type KeelLogLine,
  type KeelLogPeriod,
  type KeelLogState,
} from '@globalart/keel/log';
import type { CallError } from '@globalart/keel/meta';
import { describeError } from '@globalart/keel/renderer';
import { PhxBannerComponent, PhxPanelComponent } from '@globalart/phoenix-ui';
import { Observable, Subject, firstValueFrom } from 'rxjs';
import { CONTAINER_GET, CONTAINER_LOGS, KEYS, callErrorOf, type ContainerPage } from './container';
import { followLog, type LogPhase, type LogVerdict } from './follow-log';

const HEIGHT = 440;
const MINUTE_MS = 60_000;
const SPANS: Readonly<Record<'quarter' | 'hour' | 'day', number>> = {
  quarter: 15 * MINUTE_MS,
  hour: 60 * MINUTE_MS,
  day: 24 * 60 * MINUTE_MS,
};
const REFUSING_CODES: readonly string[] = ['forbidden', 'not_found'];
const FILTERS: readonly KeelLogFilter[] = ['all', 'error'];

interface Bounds {
  since?: string;
  until: string | null;
}

function boundsOf(period: KeelLogPeriod): Bounds {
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
  selector: 'keel-containers-logs',
  imports: [KeelLogComponent, PhxBannerComponent, PhxPanelComponent],
  template: `
    <phx-panel>
      @if (phase() === 'refused') {
        <phx-banner class="notice refused" status="warning">{{ refusedBecause() }}</phx-banner>
      } @else if (endedBecause()) {
        <phx-banner class="notice ended" status="warning">{{ endedBecause() }}</phx-banner>
      }
      <keel-log
        [lines]="lines()"
        [state]="state()"
        [initialPeriod]="period()"
        [label]="name()"
        [fileName]="name() + '.log'"
        [height]="height"
        [levels]="filters"
        (period)="period.set($event)"
        (retry)="retried.next()"
      />
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .notice {
      display: block;
      margin-bottom: 12px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersLogsComponent {
  readonly container = input.required<string>();
  readonly name = input.required<string>();
  readonly engineId = input.required<string | null>();
  readonly isRunning = input.required<boolean>();
  readonly outdated = output<void>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly zone = inject(NgZone);

  protected readonly height = HEIGHT;
  protected readonly filters = FILTERS;
  protected readonly period = signal<KeelLogPeriod>({ kind: 'tail' });
  protected readonly phase = signal<LogPhase>('live');
  protected readonly endedBecause = signal<string | null>(null);
  protected readonly refusedBecause = signal<string | null>(null);
  protected readonly retried = new Subject<void>();

  protected readonly state = computed<KeelLogState>(() => {
    const phase = this.phase();
    if (phase === 'refused' || (phase === 'ended' && this.hasMoreToCome())) {
      return 'broken';
    }
    return phase;
  });

  private readonly hasMoreToCome = computed(() => {
    const period = this.period();
    const isOpen = period.kind !== 'custom' || period.to === null;
    return isOpen && this.isRunning() && this.engineId() !== null;
  });

  protected readonly lines = computed(() => {
    const id = this.container();
    const engineId = this.engineId();
    const period = this.period();
    return untracked(() => (engineId === null ? this.absent() : this.follow(id, engineId, period)));
  });

  constructor() {
    let wasRunning: boolean | null = null;
    effect(() => {
      const isRunning = this.isRunning();
      if (isRunning && wasRunning === false) {
        untracked(() => this.retried.next());
      }
      wasRunning = isRunning;
    });
  }

  private absent(): Observable<KeelLogLine> {
    return new Observable<KeelLogLine>((subscriber) => {
      this.zone.run(() => {
        this.endedBecause.set(this.i18n.t(KEYS.logGone));
        this.phase.set('ended');
      });
      subscriber.complete();
    });
  }

  private follow(id: string, engineId: string, period: KeelLogPeriod): Observable<KeelLogLine> {
    const { since, until } = boundsOf(period);
    return followLog(since === undefined ? { id } : { id, since }, until, {
      retried: this.retried,
      note: (text) => this.zone.run(() => this.endedBecause.set(text)),
      open: (asked) => this.client.stream(CONTAINER_LOGS, asked),
      verdict: () => this.verdict(id, engineId),
      moved: () =>
        this.zone.run(() => {
          this.endedBecause.update((note) => note ?? this.i18n.t(KEYS.logGone));
          this.outdated.emit();
        }),
      phase: (phase) => this.zone.run(() => this.phase.set(phase)),
    });
  }

  private async verdict(id: string, engineId: string): Promise<LogVerdict> {
    this.refusedBecause.set(null);
    try {
      await firstValueFrom(this.client.descriptor(CONTAINER_LOGS));
      const page = await firstValueFrom(this.client.call<ContainerPage>(CONTAINER_GET, { id }));
      if (!page.ok) {
        return this.refusalOf(page.error);
      }
      return page.data.engineId === engineId ? 'again' : 'moved';
    } catch (error) {
      return this.refusalOf(callErrorOf(error));
    }
  }

  private refusalOf(error: CallError): LogVerdict {
    if (!REFUSING_CODES.includes(error.code)) {
      return 'again';
    }
    this.refusedBecause.set(describeError(this.i18n, error));
    return 'refused';
  }
}
