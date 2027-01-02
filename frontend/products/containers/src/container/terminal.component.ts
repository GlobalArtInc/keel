import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { KeelDates, KeelI18n, KeelPipes } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { describeError, injectKeelViewContext } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxPanelComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import {
  PhxPipeDuplex,
  PhxTerminalComponent,
  type PhxTerminalSize,
} from '@globalart/phoenix-ui/terminal';
import { CONTAINER_TERMINAL, KEYS, type TerminalOffer } from './container';

export type ContainerShell = 'auto' | 'sh' | 'bash' | 'ash';

const SHELLS: readonly ContainerShell[] = ['auto', 'sh', 'bash', 'ash'];

const OPENED_AT: Intl.DateTimeFormatOptions = {
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
};

@Component({
  selector: 'keel-containers-terminal',
  imports: [
    PhxTerminalComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxPanelComponent,
    PhxSelectComponent,
  ],
  template: `
    @if (duplex() === null && !offer()?.allowed) {
      @if (offer()?.reason; as reason) {
        <phx-panel>
          <p class="refused">{{ t(reason) }}</p>
        </phx-panel>
      }
    } @else {
      <phx-banner class="audit" status="info">{{ audit() }}</phx-banner>
      <phx-panel>
        <div class="picks">
          <phx-select
            class="pick shell"
            [label]="t(keys.terminalShell)"
            [options]="shellOptions()"
            [value]="shell()"
            [disabled]="live()"
            (change)="pickShell($event)"
          />
          @if (duplex() === null) {
            <button
              phxButton="primary"
              type="button"
              icon="terminal"
              class="open-terminal"
              (click)="open()"
            >
              {{ t(keys.terminalOpen) }}
            </button>
          }
        </div>
        @if (failure(); as failure) {
          <phx-banner class="failure" status="danger" role="alert">{{ failure }}</phx-banner>
        }
        @if (duplex(); as duplex) {
          @if (ending(); as ending) {
            <phx-banner class="ending" status="warning" role="status">{{ ending }}</phx-banner>
          }
          <phx-terminal [duplex]="duplex" [retryText]="t(keys.terminalOpen)">
            {{ t(keys.terminalIdle) }}
          </phx-terminal>
        } @else {
          <p class="idle">{{ t(keys.terminalIdle) }}</p>
        }
      </phx-panel>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    phx-banner {
      display: block;
    }
    .picks {
      display: flex;
      flex-wrap: wrap;
      align-items: flex-end;
      gap: 12px;
      margin-bottom: 12px;
    }
    .pick {
      width: min(100%, 240px);
    }
    .failure,
    .ending {
      margin-bottom: 12px;
    }
    .idle,
    .refused {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersTerminalComponent {
  readonly container = input.required<string>();
  readonly offer = input.required<TerminalOffer | null>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly pipes = inject(KeelPipes);
  private readonly principal = injectKeelViewContext().principal;

  protected readonly keys = KEYS;

  readonly duplex = signal<PhxPipeDuplex<CallError> | null>(null);
  readonly used = computed(() => this.duplex() !== null);
  readonly live = computed(() => {
    const duplex = this.duplex();
    return duplex !== null && duplex.state() !== 'closed';
  });
  readonly shell = signal<ContainerShell>('auto');
  private readonly openedAt = signal<Date | null>(null);

  protected readonly shellOptions = computed<PhxSelectOption<ContainerShell>[]>(() =>
    SHELLS.map((shell) => ({
      value: shell,
      label: shell === 'auto' ? this.t(KEYS.terminalAuto) : shell,
    })),
  );
  protected readonly audit = computed(() => {
    const recorded = this.t(KEYS.terminalAudit);
    const openedAt = this.openedAt();
    const name = this.principal?.login;
    if (openedAt === null || !name) {
      return recorded;
    }
    const time = this.dates.format(openedAt, OPENED_AT);
    return `${this.t(KEYS.terminalOpenedBy, { name, time })} ${recorded}`;
  });
  private readonly refusal = signal<CallError | null>(null);
  protected readonly failure = computed(() => {
    const error = this.refusal();
    return error ? describeError(this.i18n, error) : null;
  });
  protected readonly ending = computed(() => {
    const ending = this.duplex()?.ending();
    return ending ? this.t(`${KEYS.terminalEnd}.${ending}`) : null;
  });

  constructor() {
    effect(() => {
      const duplex = this.duplex();
      const state = duplex?.state();
      if (state === 'open') {
        untracked(() => this.openedAt.set(new Date()));
      } else if (duplex !== null && state === 'closed' && !duplex.opened()) {
        untracked(() => this.giveUp(duplex));
      }
    });
    inject(DestroyRef).onDestroy(() => this.close());
  }

  open(): void {
    if (this.duplex() !== null) {
      return;
    }
    this.refusal.set(null);
    this.duplex.set(
      new PhxPipeDuplex((size) =>
        this.pipes.open(CONTAINER_TERMINAL, this.params(size), { once: true }),
      ),
    );
  }

  close(): void {
    this.duplex()?.close();
  }

  protected pickShell(value: unknown): void {
    const shell = SHELLS.find((candidate) => candidate === value);
    if (shell !== undefined) {
      this.shell.set(shell);
    }
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  private giveUp(duplex: PhxPipeDuplex<CallError>): void {
    this.refusal.set(duplex.error());
    this.openedAt.set(null);
    this.duplex.set(null);
  }

  private params(size: PhxTerminalSize): Record<string, unknown> {
    return {
      id: this.container(),
      shell: this.shell(),
      columns: size.columns,
      rows: size.rows,
    };
  }
}
