import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxProgressBarComponent } from '@globalart/phoenix-ui';
import { HOT_SHARE, KEYS, NODES_SHOWN, type NodesView } from './cluster';
import { percent, roleText } from './format';

export interface Meter {
  id: string;
  label: string;
  value: number | null;
  text: string;
  hot: boolean;
}

export interface NodeRow {
  name: string;
  role: string;
  ready: boolean;
  meters: Meter[];
  pods: string;
}

@Component({
  selector: 'keel-kube-nodes',
  imports: [PhxProgressBarComponent],
  template: `
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.node) }}</th>
            <th scope="col" class="wide">{{ t(keys.role) }}</th>
            @if (numbers()) {
              <th scope="col">{{ t(keys.nodeCpu) }}</th>
              <th scope="col">{{ t(keys.nodeMemory) }}</th>
            }
            <th scope="col" class="number">{{ t(keys.nodePods) }}</th>
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row.name) {
            <tr [attr.data-node]="row.name">
              <th scope="row">
                {{ row.name }}
                @if (!row.ready) {
                  <span class="state" data-tone="danger">{{ t(keys.notReady) }}</span>
                }
              </th>
              <td class="wide">{{ row.role }}</td>
              @if (numbers()) {
                @for (meter of row.meters; track meter.id) {
                  <td [attr.data-meter]="meter.id">
                    <span class="use">
                      @if (meter.value !== null) {
                        <phx-progress-bar
                          class="meter"
                          [value]="meter.value"
                          [color]="meter.hot ? 'warning' : 'accent'"
                          [label]="meter.label"
                        />
                      }
                      <span class="share">{{ meter.text }}</span>
                    </span>
                  </td>
                }
              }
              <td class="number">{{ row.pods }}</td>
            </tr>
          }
        </tbody>
      </table>
      @if (hidden()) {
        <div class="none shown">{{ shownText() }}</div>
      }
    } @else {
      <p class="none">{{ t(keys.noNodes) }}</p>
    }
    @if (open()) {
      <div class="more">
        <button type="button" class="link open-nodes" (click)="opened.emit()">
          {{ t(keys.openNodes) }}
        </button>
      </div>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    th[scope='row'] {
      color: var(--phx-ink);
    }
    th[scope='row'] .state {
      display: block;
    }
    .state::before {
      margin-right: 6px;
    }
    .use {
      display: flex;
      gap: 8px;
      align-items: center;
    }
    .meter {
      flex: 0 0 88px;
      width: 88px;
    }
    .share {
      white-space: nowrap;
    }
    .more,
    .shown {
      margin: 12px 0 0;
    }
    @container (max-width: 520px) {
      .meter {
        flex-basis: 40px;
        width: 40px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeNodesComponent {
  readonly nodes = input.required<NodesView>();
  readonly numbers = input(true);
  readonly open = input(false);

  readonly opened = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly rows = computed<NodeRow[]>(() =>
    this.nodes()
      .rows.slice(0, NODES_SHOWN)
      .map((node) => ({
        name: node.name,
        role: roleText(node.roles, this.translate),
        ready: node.ready,
        meters: [
          this.meter('cpu', node.name, KEYS.nodeCpu, node.cpu),
          this.meter('memory', node.name, KEYS.nodeMemory, node.memory),
        ],
        pods: typeof node.pods === 'number' ? String(node.pods) : '—',
      })),
  );
  protected readonly hidden = computed(() => this.nodes().total > this.rows().length);
  protected readonly shownText = computed(() =>
    this.i18n.t(KEYS.nodesShown, { shown: this.rows().length, total: this.nodes().total }),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private meter(id: string, node: string, label: string, share?: number | null): Meter {
    const known = typeof share === 'number';
    return {
      id,
      label: `${node}: ${this.i18n.t(label)}`,
      value: known ? Math.round(share * 100) : null,
      text: known ? percent(share) : '—',
      hot: known && share > HOT_SHARE,
    };
  }
}
