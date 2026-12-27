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
import { KEYS, type ContainerPage, type PortView, type PublicationRow } from './container';
import { LOOPBACK, PUBLICATION_STYLES, Publications, type ShownPublication } from './publications';
import { TABLE_STYLES } from './table.styles';

const LONGEST_IPV4_SOCKET = 21;

interface Line extends ShownPublication {
  key: string;
  socket: string;
  inside: string;
  reach: string;
}

function socketOf({ address, serverPort }: PortView): string {
  const host = address.includes(':') ? `[${address}]` : address;
  return host ? `${host}:${serverPort}` : `${serverPort}`;
}

function homeOf(ports: PortView[], inside: string): number {
  const loopback = ports.findIndex(
    (port) => port.containerPort === inside && port.address === LOOPBACK,
  );
  return loopback === -1 ? ports.findIndex((port) => port.containerPort === inside) : loopback;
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
    @if (lines().length || failure()) {
      <keel-containers-card class="address" [heading]="t(keys.address)">
        @if (lines().length) {
          <table>
            <thead>
              <tr>
                <th>{{ t(keys.addressColumn) }}</th>
                <th>{{ t(keys.inside) }}</th>
                <th>{{ t(keys.openTo) }}</th>
                @if (published()) {
                  <td></td>
                }
              </tr>
            </thead>
            <tbody>
              @for (line of lines(); track line.key) {
                <tr [attr.data-port]="line.inside">
                  <td [class.whole]="line.socket.length <= longest">{{ line.socket }}</td>
                  <td class="whole">{{ line.inside }}</td>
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
                      {{ line.reach }}
                    }
                  </td>
                  @if (published()) {
                    <td class="actions">
                      <div class="tools">
                        @if (line.publish; as entry) {
                          <button
                            phxButton
                            type="button"
                            [attr.data-action]="entry.action.id"
                            [disabled]="acting() !== null"
                            (click)="act(entry.action, line)"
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
                            @for (entry of line.menu; track entry.action.id) {
                              <phx-dropdown-item
                                [icon]="entry.icon"
                                [appearance]="entry.action.role === 'delete' ? 'danger' : 'default'"
                                [attr.data-action]="entry.action.id"
                                (select)="menu.select(); act(entry.action, line)"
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
        }
        @if (failure(); as error) {
          <div class="unread">
            <span>{{ t(keys.publicationsUnread, { reason: describe(error) }) }}</span>
            <button phxButton type="button" class="again" (click)="load()">{{ t(retry) }}</button>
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
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersAddressComponent {
  readonly page = input.required<ContainerPage>();

  private readonly i18n = inject(KeelI18n);
  private readonly publications = new Publications(() => ({ container: this.page().id }));

  protected readonly published = this.publications.published;
  protected readonly failure = this.publications.failure;
  protected readonly acting = this.publications.acting;

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly longest = LONGEST_IPV4_SOCKET;

  protected readonly lines = computed<Line[]>(() => {
    const { ports } = this.page();
    const rows = this.published()?.rows ?? [];
    const byPort = new Map(rows.map((row) => [row.port, row]));
    const inside = new Set(ports.map((port) => port.containerPort));
    const lines = ports.map((port, index) => {
      const row =
        index === homeOf(ports, port.containerPort)
          ? (byPort.get(port.containerPort) ?? null)
          : null;
      const reach = port.reach ? this.t(`containers.container.view.address.${port.reach}`) : '';
      return this.lineOf(`port:${index}`, socketOf(port), port.containerPort, reach, row);
    });
    const orphans = rows
      .filter((row) => row.publication !== null && !inside.has(row.port))
      .map((row) => this.lineOf(row.id, EMPTY_VALUE, row.port, '', row));
    return [...lines, ...orphans];
  });

  load(): void {
    this.publications.load();
  }

  protected act(action: Action, line: Line): Promise<void> {
    return this.publications.act(action, line);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private lineOf(
    key: string,
    socket: string,
    inside: string,
    reach: string,
    row: PublicationRow | null,
  ): Line {
    return { key, socket, inside, reach, ...this.publications.shownOf(row) };
  }
}
