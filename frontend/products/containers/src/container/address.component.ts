import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { Action, CallError } from '@globalart/keel/meta';
import { EMPTY_VALUE, RETRY_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconButtonComponent,
  PhxIconComponent,
} from '@globalart/phoenix-ui';
import { ContainersCardComponent } from './card.component';
import {
  KEYS,
  type ContainerPage,
  type PortRow,
  type PortView,
  type PublicationRow,
} from './container';
import {
  LOOPBACK,
  PUBLICATION_STYLES,
  Ports,
  Publications,
  type Offered,
  type ShownPublication,
} from './publications';
import { TABLE_STYLES } from './table.styles';

const LONGEST_IPV4_SOCKET = 21;
const EVERY_ADDRESS = '0.0.0.0';

type EntrySource = 'port' | 'publication';

interface MenuEntry extends Offered {
  key: string;
  source: EntrySource;
  isDanger: boolean;
}

interface Place {
  key: string;
  socket: string;
  inside: string;
  reach: string;
  isExposed: boolean;
  port: PortRow | null;
}

interface Line extends Place, Omit<ShownPublication, 'menu'> {
  menu: MenuEntry[];
}

function socketOf({ address, serverPort }: PortView): string {
  const host = address.includes(':') ? `[${address}]` : address;
  return host ? `${host}:${serverPort}` : `${serverPort}`;
}

function placeOf(address: string, serverPort: number, inside: string): string {
  return `${address || EVERY_ADDRESS} ${serverPort} ${inside}`;
}

function menuEntries(offered: Offered[], source: EntrySource): MenuEntry[] {
  return offered.map((entry) => {
    const confirm = entry.action.confirm ?? false;
    const isDanger =
      entry.action.role === 'delete' ||
      (typeof confirm === 'object' && confirm.destructive === true);
    return { ...entry, key: `${source}:${entry.action.id}`, source, isDanger };
  });
}

function homeOf(ports: PortView[], inside: string): number {
  const same = ports.filter((port) => port.containerPort === inside);
  const fit = same.filter((port) => port.forWebsites);
  const candidates = fit.length ? fit : same;
  const home = candidates.find((port) => port.address === LOOPBACK) ?? candidates.at(0);
  return home === undefined ? -1 : ports.indexOf(home);
}

@Component({
  selector: 'keel-containers-address',
  imports: [
    ContainersCardComponent,
    PhxButtonComponent,
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxIconButtonComponent,
    PhxIconComponent,
  ],
  template: `
    @if (lines().length || failure() || page().canChangePorts) {
      <keel-containers-card class="address" [heading]="t(keys.address)">
        @if (lines().length) {
          <div class="ports">
            <table>
              <thead>
                <tr>
                  <th>{{ t(keys.addressColumn) }}</th>
                  <th>{{ t(keys.inside) }}</th>
                  <th>{{ t(keys.openTo) }}</th>
                  @if (equipped()) {
                    <td></td>
                  }
                </tr>
              </thead>
              <tbody>
                @for (line of lines(); track line.key) {
                  <tr [attr.data-port]="line.inside">
                    <td class="socket" [class.whole]="line.socket.length <= longest">
                      {{ line.socket }}
                    </td>
                    <td class="whole inside">{{ line.inside }}</td>
                    <td class="reach">
                      @if (line.site; as site) {
                        @if (site.url) {
                          <a class="domain" [attr.href]="site.url" target="_blank" rel="noopener">
                            {{ site.domain }}
                            <phx-icon name="external-link" [size]="14" />
                          </a>
                        } @else {
                          <span class="domain">{{ site.domain }}</span>
                        }
                        @if (site.detail) {
                          <span class="detail" [class.warned]="site.isWarning">{{
                            site.detail
                          }}</span>
                        }
                      } @else {
                        <span [class.exposed]="line.isExposed">{{ line.reach }}</span>
                      }
                    </td>
                    @if (equipped()) {
                      <td class="actions">
                        <div class="tools">
                          @if (line.publish; as entry) {
                            <button
                              phxButton
                              type="button"
                              [attr.data-action]="entry.action.id"
                              [disabled]="acting() !== null"
                              (click)="publish(entry.action, line)"
                            >
                              {{ entry.label }}
                            </button>
                          }
                          @if (line.menu.length) {
                            <button
                              phxIconButton
                              type="button"
                              class="more"
                              icon="ellipsis-vertical"
                              size="small"
                              [label]="t(keys.addressActions)"
                              [title]="t(keys.addressActions)"
                              [active]="menu.open()"
                              [disabled]="acting() !== null"
                              [loading]="acting() === line.key"
                              [phxDropdownTrigger]="menu"
                            ></button>
                            <phx-dropdown
                              #menu
                              menu
                              align="end"
                              mobileSheet
                              [label]="t(keys.addressActions)"
                            >
                              @for (entry of line.menu; track entry.key) {
                                <phx-dropdown-item
                                  [icon]="entry.icon"
                                  [appearance]="entry.isDanger ? 'danger' : 'default'"
                                  [attr.data-action]="entry.action.id"
                                  [attr.data-of]="entry.source"
                                  (select)="menu.select(); choose(entry, line)"
                                >
                                  {{ entry.label }}
                                </phx-dropdown-item>
                              }
                            </phx-dropdown>
                          }
                        </div>
                      </td>
                    }
                  </tr>
                }
              </tbody>
            </table>
          </div>
        } @else if (page().canChangePorts) {
          <span class="none">{{ t(keys.noPorts) }}</span>
        }
        @if (addition(); as entry) {
          <button
            phxButton
            type="button"
            class="add"
            [icon]="entry.icon"
            [attr.data-action]="entry.action.id"
            [disabled]="acting() !== null"
            (click)="add(entry.action)"
          >
            {{ entry.label }}
          </button>
        }
        @if (failure(); as error) {
          <div class="unread">
            <span>{{ t(keys.publicationsUnread, { reason: describe(error) }) }}</span>
            <button phxButton type="button" class="again" (click)="load()">{{ t(retry) }}</button>
          </div>
        }
        @if (portsFailure(); as error) {
          <div class="unread ports-unread">
            <span>{{ describe(error) }}</span>
            <button phxButton type="button" class="again" (click)="loadPorts()">
              {{ t(retry) }}
            </button>
          </div>
        }
      </keel-containers-card>
    }
  `,
  styles: [
    TABLE_STYLES,
    PUBLICATION_STYLES,
    `
      :host {
        display: contents;
      }
      .whole {
        white-space: nowrap;
      }
      .ports {
        position: relative;
        container: containers-ports / inline-size;
      }
      .exposed {
        color: color-mix(in srgb, var(--phx-warning) 65%, var(--phx-ink));
      }
      .none {
        color: var(--phx-ink-muted);
      }
      .add {
        align-self: flex-start;
      }
      @container containers-ports (max-width: 420px) {
        thead {
          position: absolute;
          width: 1px;
          height: 1px;
          overflow: hidden;
          clip-path: inset(50%);
        }
        table,
        tbody {
          display: block;
        }
        tbody tr {
          display: grid;
          grid-template-columns: minmax(0, 1fr) auto;
          align-items: center;
          gap: 4px 12px;
          padding: 10px 0;
          border-bottom: 1px solid var(--phx-line);
        }
        tbody tr:last-child {
          border-bottom: 0;
        }
        tbody td {
          padding: 0;
          border-bottom: 0;
        }
        tbody td.socket {
          grid-area: 1 / 1;
        }
        tbody td.inside {
          grid-area: 1 / 2;
          justify-self: end;
          color: var(--phx-ink-muted);
        }
        tbody td.reach {
          grid-area: 2 / 1;
        }
        tbody td.actions {
          grid-area: 2 / 2;
          width: auto;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersAddressComponent {
  readonly page = input.required<ContainerPage>();

  private readonly i18n = inject(KeelI18n);
  private readonly publications = new Publications(() => ({ container: this.page().id }));
  private readonly ports = new Ports(() =>
    this.page().canChangePorts ? { container: this.page().id } : null,
  );

  protected readonly failure = this.publications.failure;
  protected readonly portsFailure = this.ports.failure;
  protected readonly acting = computed(() => this.publications.acting() ?? this.ports.acting());
  protected readonly addition = computed(() => this.ports.addition());

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly longest = LONGEST_IPV4_SOCKET;

  protected readonly lines = computed<Line[]>(() => {
    const { ports } = this.page();
    const rows = this.publications.published()?.rows ?? [];
    const byPort = new Map(rows.map((row) => [row.port, row]));
    const changeable = new Map(
      (this.ports.listed()?.rows ?? []).map((row) => [
        placeOf(row.address, row.serverPort, row.port),
        row,
      ]),
    );
    const inside = new Set(ports.map((port) => port.containerPort));
    const lines = ports.map((port, index) => {
      const row =
        index === homeOf(ports, port.containerPort)
          ? (byPort.get(port.containerPort) ?? null)
          : null;
      const place = {
        key: `port:${index}`,
        socket: socketOf(port),
        inside: port.containerPort,
        reach: port.reach ? this.t(`containers.container.view.address.${port.reach}`) : '',
        isExposed: port.reach === 'internet',
        port: changeable.get(placeOf(port.address, port.serverPort, port.containerPort)) ?? null,
      };
      return this.lineOf(place, row);
    });
    const orphans = rows
      .filter((row) => row.publication !== null && !inside.has(row.port))
      .map((row) => {
        const place = {
          key: row.id,
          socket: EMPTY_VALUE,
          inside: row.port,
          reach: '',
          isExposed: false,
          port: null,
        };
        return this.lineOf(place, row);
      });
    return [...lines, ...orphans];
  });

  protected readonly equipped = computed(() =>
    this.lines().some((line) => line.publish !== null || line.menu.length > 0),
  );

  load(): void {
    this.publications.load();
  }

  loadPorts(): void {
    this.ports.load();
  }

  protected async publish(action: Action, line: Line): Promise<void> {
    await this.publications.act(action, line);
    if (!action.screen) {
      this.loadPorts();
    }
  }

  protected async choose(entry: MenuEntry, line: Line): Promise<void> {
    if (entry.source === 'publication') {
      await this.publish(entry.action, line);
    } else if (line.port !== null) {
      await this.ports.act(entry.action, line.key, line.port);
      if (!entry.action.screen) {
        this.load();
      }
    }
  }

  protected add(action: Action): Promise<void> {
    return this.ports.add(action);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private lineOf(place: Place, row: PublicationRow | null): Line {
    const { menu, ...shown } = this.publications.shownOf(row);
    const own = place.port === null ? null : this.ports.offeredOn(place.port);
    return {
      ...place,
      ...shown,
      menu: [
        ...menuEntries(own?.changes ?? [], 'port'),
        ...menuEntries(menu, 'publication'),
        ...menuEntries(own?.removal ?? [], 'port'),
      ],
    };
  }
}
