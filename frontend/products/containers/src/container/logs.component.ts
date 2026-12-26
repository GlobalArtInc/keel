import {
  ChangeDetectionStrategy,
  Component,
  NgZone,
  computed,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  KeelLogComponent,
  type KeelLogLine,
  type KeelLogPeriod,
  type KeelLogState,
} from '@globalart/keel/log';
import { describeError } from '@globalart/keel/renderer';
import { PhxBannerComponent, PhxPanelComponent } from '@globalart/phoenix-ui';
import { Subject, firstValueFrom, type Observable } from 'rxjs';
import { CONTAINER_LOGS, callErrorOf } from './container';
import { followLog, type LogPhase } from './follow-log';

const HEIGHT = 440;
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

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly zone = inject(NgZone);

  protected readonly height = HEIGHT;
  protected readonly period = signal<KeelLogPeriod>({ kind: 'tail' });
  protected readonly phase = signal<LogPhase>('live');
  protected readonly endedBecause = signal<string | null>(null);
  protected readonly refusedBecause = signal<string | null>(null);
  protected readonly retried = new Subject<void>();

  protected readonly state = computed<KeelLogState>(() => {
    const phase = this.phase();
    return phase === 'refused' ? 'broken' : phase;
  });

  protected readonly lines = computed(() => {
    const id = this.container();
    const period = this.period();
    return untracked(() => this.follow(id, period));
  });

  private follow(id: string, period: KeelLogPeriod): Observable<KeelLogLine> {
    const { since, until } = boundsOf(period);
    return followLog(since === undefined ? { id } : { id, since }, until, {
      retried: this.retried,
      note: (text) => this.zone.run(() => this.endedBecause.set(text)),
      open: (asked) => this.client.stream(CONTAINER_LOGS, asked),
      allowed: () => this.allowed(),
      phase: (phase) => this.zone.run(() => this.phase.set(phase)),
    });
  }

  private async allowed(): Promise<boolean> {
    this.refusedBecause.set(null);
    try {
      await firstValueFrom(this.client.descriptor(CONTAINER_LOGS));
    } catch (error) {
      const refusal = callErrorOf(error);
      if (REFUSING_CODES.includes(refusal.code)) {
        this.refusedBecause.set(describeError(this.i18n, refusal));
        return false;
      }
    }
    return true;
  }
}
