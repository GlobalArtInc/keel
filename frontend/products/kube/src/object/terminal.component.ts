import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  untracked,
} from '@angular/core';
import { KeelDates, KeelI18n, KeelPipes } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { describeError, injectKeelViewContext } from '@globalart/keel/renderer';
import {
  KeelPipeDuplex,
  KeelTerminalComponent,
  type KeelTerminalSize,
} from '@globalart/keel/terminal';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxPanelComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import { TIME } from '../shared/time';
import { mainContainer } from '../workload/format';
import {
  OBJECT_KEYS,
  POD_TERMINAL,
  TERMINAL_END_KEYS,
  TERMINAL_KEYS,
  TERMINAL_LOST_KEY,
  TERMINAL_OFF_REASON,
  type ObjectContainer,
  type Offer,
} from './object';

export type PodShell = 'auto' | 'sh' | 'bash' | 'ash';

const SAID_BY_SERVER = 'done';

const SHELLS: readonly PodShell[] = ['auto', 'sh', 'bash', 'ash'];

function reachable(containers: readonly ObjectContainer[]): ObjectContainer[] {
  const main = mainContainer({ containers });
  return containers
    .filter((container) => !container.init || container.status === 'running')
    .sort((one, other) => Number(other === main) - Number(one === main));
}

@Component({
  selector: 'keel-kube-pod-terminal',
  imports: [
    KeelTerminalComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxPanelComponent,
    PhxSelectComponent,
  ],
  template: `
    @if (duplex() === null && !offer().allowed) {
      @if (offer().reason; as reason) {
        <phx-panel>
          <p class="refused">{{ t(reason) }}</p>
          @if (reason === switchedOff && editable()) {
            <button
              phxButton
              type="button"
              icon="pencil"
              class="edit-cluster"
              (click)="edited.emit()"
            >
              {{ t(editClusterKey) }}
            </button>
          }
        </phx-panel>
      }
    } @else {
      <phx-banner class="audit" status="info">{{ audit() }}</phx-banner>
      <phx-panel>
        <div class="picks">
          @if (containerOptions().length > 1) {
            <phx-select
              class="pick container"
              [label]="t(keys.container)"
              [options]="containerOptions()"
              [value]="container()"
              [disabled]="live()"
              (change)="pickContainer($event)"
            />
          }
          <phx-select
            class="pick shell"
            [label]="t(keys.shell)"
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
              [disabled]="container() === null"
              (click)="open()"
            >
              {{ t(keys.open) }}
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
          <keel-terminal [duplex]="duplex" [retryText]="t(keys.open)">
            {{ t(keys.idle) }}
          </keel-terminal>
        } @else {
          <p class="idle">{{ t(keys.idle) }}</p>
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
    .edit-cluster {
      margin-top: 12px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePodTerminalComponent {
  readonly pod = input.required<string>();
  readonly containers = input.required<readonly ObjectContainer[]>();
  readonly offer = input.required<Offer>();
  readonly editable = input(false);
  readonly edited = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly pipes = inject(KeelPipes);
  private readonly principal = injectKeelViewContext().principal;

  protected readonly keys = TERMINAL_KEYS;
  protected readonly editClusterKey = OBJECT_KEYS.editCluster;
  protected readonly switchedOff = TERMINAL_OFF_REASON;

  readonly duplex = signal<KeelPipeDuplex | null>(null);
  readonly used = computed(() => this.duplex() !== null);
  readonly live = computed(() => {
    const duplex = this.duplex();
    return duplex !== null && duplex.state() !== 'closed';
  });
  readonly shell = signal<PodShell>('auto');
  private readonly choices = computed(() => reachable(this.containers()));
  readonly container = linkedSignal<ObjectContainer[], string | null>({
    source: () => this.choices(),
    computation: (containers, previous) => {
      const held = previous?.value ?? null;
      return containers.some(({ name }) => name === held) ? held : (containers[0]?.name ?? null);
    },
  });
  private readonly openedAt = signal<Date | null>(null);

  protected readonly containerOptions = computed<PhxSelectOption<string>[]>(() =>
    this.choices().map(({ name }) => ({ value: name, label: name })),
  );
  protected readonly shellOptions = computed<PhxSelectOption<PodShell>[]>(() =>
    SHELLS.map((shell) => ({
      value: shell,
      label: shell === 'auto' ? this.t(TERMINAL_KEYS.auto) : shell,
    })),
  );
  protected readonly audit = computed(() => {
    const recorded = this.t(TERMINAL_KEYS.audit);
    const openedAt = this.openedAt();
    const name = this.principal?.login;
    if (openedAt === null || !name) {
      return recorded;
    }
    const time = this.dates.format(openedAt, TIME);
    return `${this.t(TERMINAL_KEYS.openedBy, { name, time })} ${recorded}`;
  });
  private readonly refusal = signal<CallError | null>(null);
  protected readonly failure = computed(() => {
    const error = this.refusal();
    return error ? describeError(this.i18n, error) : null;
  });
  protected readonly ending = computed(() => {
    const duplex = this.duplex();
    const reason = duplex?.reason() ?? '';
    if (!duplex?.ended() || reason === SAID_BY_SERVER) {
      return null;
    }
    return this.t(TERMINAL_END_KEYS.get(reason) ?? TERMINAL_LOST_KEY);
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
    if (this.duplex() !== null || this.container() === null) {
      return;
    }
    this.refusal.set(null);
    this.duplex.set(
      new KeelPipeDuplex((size) =>
        this.pipes.open(POD_TERMINAL, this.params(size), { once: true }),
      ),
    );
  }

  close(): void {
    this.duplex()?.close();
  }

  protected pickContainer(value: unknown): void {
    if (typeof value === 'string') {
      this.container.set(value);
    }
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

  private giveUp(duplex: KeelPipeDuplex): void {
    this.refusal.set(duplex.error());
    this.openedAt.set(null);
    this.duplex.set(null);
  }

  private params(size: KeelTerminalSize): Record<string, unknown> {
    return {
      id: this.pod(),
      container: this.container(),
      shell: this.shell(),
      columns: size.columns,
      rows: size.rows,
    };
  }
}
