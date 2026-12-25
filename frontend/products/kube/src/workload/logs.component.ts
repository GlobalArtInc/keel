import {
  ChangeDetectionStrategy,
  Component,
  NgZone,
  computed,
  inject,
  input,
  output,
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
import {
  PhxBannerComponent,
  PhxCheckboxComponent,
  PhxPanelComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import { firstValueFrom, type Observable } from 'rxjs';
import { followLog, type LogPhase } from './follow-log';
import { mainContainer } from './format';
import {
  FORBIDDEN_REASON,
  KEYS,
  LOG_BROKEN_NOTE,
  UNAUTHORIZED_REASON,
  WORKLOAD_LOG,
  callErrorOf,
  type LogChoice,
  type PodView,
} from './workload';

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
  selector: 'keel-kube-logs',
  imports: [
    KeelLogComponent,
    PhxBannerComponent,
    PhxCheckboxComponent,
    PhxPanelComponent,
    PhxSelectComponent,
  ],
  template: `
    <phx-panel>
      @if (choice(); as choice) {
        @if (podOptions().length > 1 || containerOptions().length > 1 || withPrevious()) {
          <div class="picks">
            @if (podOptions().length > 1) {
              <phx-select
                class="pick pod"
                [label]="t(keys.logPod)"
                [options]="podOptions()"
                [value]="choice.pod"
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
          <phx-banner class="refused" status="warning">{{ t(keys.logRefused) }}</phx-banner>
        }
        @if (lines(); as lines) {
          <keel-log
            [lines]="lines"
            [state]="state()"
            [initialPeriod]="period()"
            [label]="choice.pod + ' · ' + choice.container"
            [fileName]="choice.pod + '-' + choice.container + '.log'"
            [height]="height"
            (period)="period.set($event)"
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
    .refused {
      display: block;
      margin-bottom: 12px;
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
  readonly workload = input.required<string>();
  readonly pods = input.required<readonly PodView[]>();
  readonly choice = input.required<LogChoice | null>();
  readonly reason = input<string | null>(null);
  readonly blocked = input(false);

  readonly chosen = output<LogChoice>();
  readonly interrupted = output<void>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly zone = inject(NgZone);

  protected readonly keys = KEYS;
  protected readonly height = HEIGHT;
  protected readonly period = signal<KeelLogPeriod>({ kind: 'tail' });
  protected readonly phase = signal<LogPhase>('live');

  protected readonly state = computed<KeelLogState>(() => {
    const phase = this.phase();
    return phase === 'refused' ? 'broken' : phase;
  });
  private readonly pod = computed(() =>
    this.pods().find((pod) => pod.name === this.choice()?.pod),
  );
  private readonly container = computed(() =>
    this.pod()?.containers.find((container) => container.name === this.choice()?.container),
  );
  protected readonly podOptions = computed<PhxSelectOption<string>[]>(() =>
    this.pods().map((pod) => ({ value: pod.name, label: pod.name })),
  );
  protected readonly containerOptions = computed<PhxSelectOption<string>[]>(() =>
    (this.pod()?.containers ?? []).map((container) => ({
      value: container.name,
      label: container.name,
    })),
  );
  protected readonly withPrevious = computed(
    () => (this.container()?.restarts ?? 0) > 0 || this.choice()?.previous === true,
  );

  private readonly asked = computed(() => {
    const choice = this.choice();
    return choice === null
      ? null
      : JSON.stringify([
          this.workload(),
          choice.pod,
          choice.container,
          choice.previous,
          this.period(),
        ]);
  });

  protected readonly lines = computed(() => {
    if (this.asked() === null) {
      return null;
    }
    return untracked(() => {
      const choice = this.choice();
      return choice === null ? null : this.follow(choice);
    });
  });

  protected pickPod(value: unknown): void {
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

  private follow(choice: LogChoice): Observable<KeelLogLine> {
    const { since, until } = boundsOf(this.period());
    const params = { id: this.workload(), ...choice };
    return followLog(since === undefined ? params : { ...params, since }, until, {
      open: (asked) => this.client.stream(WORKLOAD_LOG, asked),
      allowed: () => this.allowed(),
      refusal: (note) =>
        [FORBIDDEN_REASON, UNAUTHORIZED_REASON].some(
          (reason) => note === this.i18n.t(LOG_BROKEN_NOTE, { reason: this.i18n.t(reason) }),
        ),
      phase: (phase) =>
        this.zone.run(() => {
          this.phase.set(phase);
          if (phase === 'broken') {
            this.interrupted.emit();
          }
        }),
    });
  }

  private async allowed(): Promise<boolean> {
    try {
      await firstValueFrom(this.client.descriptor(WORKLOAD_LOG));
    } catch (error) {
      if (REFUSING_CODES.includes(callErrorOf(error).code)) {
        return false;
      }
    }
    return !this.blocked();
  }
}
