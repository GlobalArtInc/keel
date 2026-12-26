import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { ContainersCardComponent } from './card.component';
import {
  HEALTH_TONES,
  KEYS,
  amount,
  bytes,
  share,
  shortDigest,
  type ContainerPage,
  type PortView,
} from './container';

const COUNTING = '…';

interface Meter {
  label: string;
  text: string;
  percent: number | null;
}

interface Fact {
  label: string;
  value: string;
}

@Component({
  selector: 'keel-containers-overview',
  imports: [ContainersCardComponent],
  template: `
    <div class="columns">
      <div class="column">
        @if (meters().length || policies().length) {
          <keel-containers-card class="limits" [heading]="t(keys.limits)">
            @for (meter of meters(); track meter.label) {
              <div class="meter-row">
                <div class="meter-head">
                  <strong>{{ meter.label }}</strong>
                  <span class="muted">{{ meter.text }}</span>
                </div>
                @if (meter.percent !== null) {
                  <div class="meter" aria-hidden="true">
                    <i [style.width.%]="meter.percent"></i>
                  </div>
                }
              </div>
            }
            @if (policies().length) {
              <dl class="facts">
                @for (fact of policies(); track fact.label) {
                  <dt>{{ fact.label }}</dt>
                  <dd>{{ fact.value }}</dd>
                }
              </dl>
            }
          </keel-containers-card>
        }
        @if (page().ports.length) {
          <keel-containers-card class="address" [heading]="t(keys.address)">
            <table>
              <thead>
                <tr>
                  <th>{{ t(keys.addressColumn) }}</th>
                  <th>{{ t(keys.inside) }}</th>
                  <th>{{ t(keys.openTo) }}</th>
                </tr>
              </thead>
              <tbody>
                @for (port of page().ports; track $index) {
                  <tr>
                    <td>{{ socketOf(port) }}</td>
                    <td>{{ port.containerPort }}</td>
                    <td class="reach">
                      {{ port.reach ? t('containers.container.view.address.' + port.reach) : '' }}
                    </td>
                  </tr>
                }
              </tbody>
            </table>
          </keel-containers-card>
        }
        @if (page().volumes.length) {
          <keel-containers-card class="volumes" [heading]="t(keys.volumes)">
            <table>
              <thead>
                <tr>
                  <th>{{ t(keys.volume) }}</th>
                  <th>{{ t(keys.folder) }}</th>
                  @if (sized()) {
                    <th class="number">{{ t(keys.size) }}</th>
                  }
                </tr>
              </thead>
              <tbody>
                @for (volume of page().volumes; track volume.path) {
                  <tr>
                    <td>{{ volume.name }}</td>
                    <td>
                      {{ volume.path }}
                      @if (volume.readOnly) {
                        <span class="muted">({{ t(keys.readOnly) }})</span>
                      }
                    </td>
                    @if (sized()) {
                      <td class="number">{{ volume.size === null ? '' : size(volume.size) }}</td>
                    }
                  </tr>
                }
              </tbody>
            </table>
          </keel-containers-card>
        }
      </div>
      <div class="column">
        @if (page().health; as health) {
          <keel-containers-card class="health" [heading]="t(keys.health)">
            <dl class="facts">
              @if (health.result) {
                <dt>{{ t(keys.result) }}</dt>
                <dd>
                  <span class="state" [attr.data-tone]="healthTone()">{{ healthText() }}</span>
                </dd>
              }
              @if (health.command) {
                <dt>{{ t(keys.checks) }}</dt>
                <dd class="mono">{{ health.command }}</dd>
              }
              @if (health.intervalSeconds !== null) {
                <dt>{{ t(keys.often) }}</dt>
                <dd>{{ t(keys.every, { seconds: health.intervalSeconds }) }}</dd>
              }
              @if (health.retries !== null) {
                <dt>{{ t(keys.unhealthyAfter) }}</dt>
                <dd>{{ t(keys.failures, { count: health.retries }) }}</dd>
              }
            </dl>
          </keel-containers-card>
        }
        <keel-containers-card class="image" [heading]="t(keys.image)">
          <dl class="facts">
            @for (fact of imageFacts(); track fact.label) {
              <dt>{{ fact.label }}</dt>
              <dd>{{ fact.value }}</dd>
            }
          </dl>
        </keel-containers-card>
        @if (page().variables.length) {
          <keel-containers-card class="variables" [heading]="t(keys.variables)">
            <table>
              <thead>
                <tr>
                  <th>{{ t(keys.variableName) }}</th>
                  <th>{{ t(keys.variableValue) }}</th>
                </tr>
              </thead>
              <tbody>
                @for (variable of page().variables; track variable.name) {
                  <tr>
                    <td>{{ variable.name }}</td>
                    <td class="mono value">{{ variable.value }}</td>
                  </tr>
                }
              </tbody>
            </table>
          </keel-containers-card>
        }
        @if (page().secrets.length) {
          <keel-containers-card class="secrets" [heading]="t(keys.secrets)">
            <table>
              <thead>
                <tr>
                  <th>{{ t(keys.secretName) }}</th>
                  <th class="number">{{ t(keys.secretValue) }}</th>
                </tr>
              </thead>
              <tbody>
                @for (secret of page().secrets; track $index) {
                  <tr>
                    <td>{{ secret.name }}</td>
                    <td class="number muted">{{ t(keys.hidden) }}</td>
                  </tr>
                }
              </tbody>
            </table>
          </keel-containers-card>
        }
      </div>
    </div>
  `,
  styles: `
    :host {
      display: block;
      container: containers-overview / inline-size;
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
    strong {
      font-weight: 600;
    }
    .muted {
      color: var(--phx-ink-muted);
    }
    .mono {
      font-family: var(--phx-font-mono);
    }
    .value {
      white-space: pre-wrap;
    }
    .meter-head {
      display: flex;
      flex-wrap: wrap;
      justify-content: space-between;
      gap: 4px 12px;
      margin-bottom: 4px;
    }
    .meter {
      height: 6px;
      overflow: hidden;
      background-color: var(--phx-line);
      border-radius: var(--phx-radius-full);
    }
    .meter i {
      display: block;
      height: 100%;
      background-color: var(--phx-accent-text);
    }
    .facts {
      display: grid;
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
      margin: 0;
    }
    .facts dt,
    .facts dd {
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
    table {
      width: 100%;
      border-collapse: collapse;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    th,
    td {
      padding: 10px 12px 10px 0;
      text-align: left;
      vertical-align: top;
      border-bottom: 1px solid var(--phx-line);
      overflow-wrap: anywhere;
    }
    tbody tr:last-child td {
      border-bottom: 0;
    }
    th:last-child,
    td:last-child {
      padding-right: 0;
    }
    th {
      font-weight: 400;
      color: var(--phx-ink-muted);
    }
    .number {
      text-align: right;
    }
    .state::before {
      display: inline-block;
      width: 8px;
      height: 8px;
      margin-right: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .state[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .state[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .state[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    @container containers-overview (max-width: 760px) {
      .columns {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersOverviewComponent {
  readonly page = input.required<ContainerPage>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;

  protected readonly meters = computed<Meter[]>(() => {
    const { isRunning, memoryUsed, memoryLimit, cpu, cpuLimit } = this.page();
    const meters: Meter[] = [];
    if (memoryUsed !== null) {
      meters.push({
        label: this.t(KEYS.memory),
        text:
          memoryLimit === null
            ? this.size(memoryUsed)
            : this.t(KEYS.of, { used: this.size(memoryUsed), limit: this.size(memoryLimit) }),
        percent: memoryLimit === null ? null : share(memoryUsed, memoryLimit),
      });
    }
    if (cpu !== null) {
      const used = amount(cpu, this.dates.locale());
      meters.push({
        label: this.t(KEYS.cpu),
        text:
          cpuLimit === null
            ? this.t(KEYS.coresUsed, { used })
            : this.t(KEYS.cores, { used, limit: amount(cpuLimit, this.dates.locale()) }),
        percent: cpuLimit === null ? null : share(cpu, cpuLimit),
      });
    } else if (isRunning && memoryUsed !== null) {
      meters.push({ label: this.t(KEYS.cpu), text: COUNTING, percent: null });
    }
    return meters;
  });

  protected readonly policies = computed<Fact[]>(() => {
    const { restartsAfterFailure, startsWithServer } = this.page();
    const facts: Fact[] = [];
    if (restartsAfterFailure !== null) {
      facts.push({
        label: this.t(KEYS.afterFailure),
        value: this.t(restartsAfterFailure ? KEYS.restarts : KEYS.stays),
      });
    }
    if (startsWithServer !== null) {
      facts.push({
        label: this.t(KEYS.withServer),
        value: this.t(startsWithServer ? KEYS.starts : KEYS.stays),
      });
    }
    return facts;
  });

  protected readonly imageFacts = computed<Fact[]>(() => {
    const { name, tag, digest, updateTag, previous } = this.page().image;
    const facts: [string, string | null][] = [
      [KEYS.imageName, name],
      [KEYS.tag, tag],
      [KEYS.digest, digest === null ? null : shortDigest(digest)],
      [KEYS.registry, updateTag === null ? null : this.t(KEYS.newer, { tag: updateTag })],
      [KEYS.previous, previous],
    ];
    return facts.flatMap(([key, value]) => (value === null ? [] : [{ label: this.t(key), value }]));
  });

  protected readonly sized = computed(() =>
    this.page().volumes.some((volume) => volume.size !== null),
  );
  protected readonly healthTone = computed(
    () => HEALTH_TONES[this.page().health?.result ?? ''] ?? 'muted',
  );
  protected readonly healthText = computed(() => {
    const result = this.page().health?.result ?? '';
    return HEALTH_TONES[result] === undefined
      ? result
      : this.t(`containers.container.view.health.${result}`);
  });

  protected socketOf({ address, serverPort }: PortView): string {
    const host = address.includes(':') ? `[${address}]` : address;
    return host ? `${host}:${serverPort}` : `${serverPort}`;
  }

  protected size(value: number): string {
    return bytes(value, this.dates.locale());
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
