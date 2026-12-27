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
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router } from '@angular/router';
import {
  KeelCallError,
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { Action, CallError, Descriptor, ListQuery, Page } from '@globalart/keel/meta';
import {
  EMPTY_VALUE,
  KeelActionRunner,
  KeelNavigation,
  RETRY_KEY,
  actionOf,
  describeError,
  iconOf,
  invalidations,
  isHidden,
  screenParamsOf,
} from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconButtonComponent,
  PhxIconComponent,
  type PhxIconName,
} from '@globalart/phoenix-ui';
import { filter, firstValueFrom } from 'rxjs';
import { ContainersCardComponent } from './card.component';
import {
  KEYS,
  PUBLICATION_ACTIONS,
  PUBLICATION_LIST,
  PUBLICATION_MASKS,
  PUBLICATION_PAGE,
  callErrorOf,
  type ContainerPage,
  type PortView,
  type PublicationRow,
} from './container';
import { TABLE_STYLES } from './table.styles';

const LONGEST_IPV4_SOCKET = 21;
const LOOPBACK = '127.0.0.1';
const UNAVAILABLE: readonly string[] = ['not_found', 'forbidden'];

interface Published {
  descriptor: Descriptor;
  rows: PublicationRow[];
}

interface Offered {
  action: Action;
  label: string;
  icon: PhxIconName | null;
}

interface Site {
  domain: string;
  url: string | null;
  detail: string;
  isWarning: boolean;
}

interface Line {
  key: string;
  socket: string;
  inside: string;
  reach: string;
  row: PublicationRow | null;
  site: Site | null;
  publish: Offered | null;
  menu: Offered[];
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
    `
      :host {
        display: contents;
      }
      .whole {
        white-space: nowrap;
      }
      tbody td {
        vertical-align: middle;
      }
      .domain {
        display: inline-block;
      }
      a.domain {
        color: var(--phx-accent-text);
        text-decoration: none;
      }
      a.domain:hover,
      a.domain:focus-visible {
        text-decoration: underline;
      }
      a.domain phx-icon {
        margin-left: 4px;
        vertical-align: middle;
      }
      .detail {
        display: block;
        font: var(--phx-text-14);
        color: var(--phx-ink-muted);
      }
      .detail.warned {
        color: color-mix(in srgb, var(--phx-warning) 65%, var(--phx-ink));
      }
      .actions {
        width: 1%;
        white-space: nowrap;
      }
      .tools {
        --phx-control-height: 28px;
        display: flex;
        align-items: center;
        justify-content: flex-end;
        gap: 8px;
      }
      .unread {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        color: color-mix(in srgb, var(--phx-warning) 65%, var(--phx-ink));
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersAddressComponent {
  readonly page = input.required<ContainerPage>();

  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly navigation = inject(KeelNavigation);

  private turn = 0;
  private reading = false;
  private outdated = false;
  private gone = false;

  protected readonly published = signal<Published | null>(null);
  protected readonly failure = signal<CallError | null>(null);
  protected readonly acting = signal<string | null>(null);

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

  constructor() {
    effect(() => {
      this.page();
      untracked(() => this.refresh());
    });
    invalidations(inject(KeelEvents).dataInvalidate$, () => PUBLICATION_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    const router = inject(Router);
    const home = router.url;
    let away = false;
    router.events
      .pipe(
        filter((event): event is NavigationEnd => event instanceof NavigationEnd),
        takeUntilDestroyed(),
      )
      .subscribe((event) => {
        if (event.urlAfterRedirects !== home) {
          away = true;
        } else if (away) {
          away = false;
          this.load();
        }
      });
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  load(): void {
    if (this.gone) {
      return;
    }
    const turn = ++this.turn;
    this.reading = true;
    this.outdated = false;
    this.read().then(
      (published) => this.settle(turn, published, null),
      (error: unknown) => {
        const failure = callErrorOf(error);
        const isUnavailable = UNAVAILABLE.includes(failure.code);
        this.settle(turn, isUnavailable ? null : this.published(), isUnavailable ? null : failure);
      },
    );
  }

  refresh(): void {
    if (this.reading) {
      this.outdated = true;
    } else {
      this.load();
    }
  }

  protected async act(action: Action, { key, row }: Line): Promise<void> {
    const published = this.published();
    if (published === null || row === null || this.acting() !== null) {
      return;
    }
    const { descriptor } = published;
    const scope = { container: this.page().id };
    const screen = action.screen ?? null;
    if (screen !== null) {
      const params = screenParamsOf(descriptor, action, scope, { ...row });
      void this.navigation.screen({ screen, params });
      return;
    }
    this.acting.set(key);
    try {
      await this.runner.run({ descriptor, action, rows: [{ ...row }], screen: scope });
      this.load();
    } finally {
      this.acting.set(null);
    }
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private async read(): Promise<Published> {
    const descriptor = await this.descriptors.get(PUBLICATION_LIST);
    const query: ListQuery = {
      page: 1,
      pageSize: PUBLICATION_PAGE,
      scope: { container: this.page().id },
    };
    const envelope = await firstValueFrom(
      this.client.call<Page<PublicationRow>>(PUBLICATION_LIST, query),
    );
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    return { descriptor, rows: envelope.data.data };
  }

  private settle(turn: number, published: Published | null, failure: CallError | null): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    this.reading = false;
    this.published.set(published);
    this.failure.set(failure);
    if (this.outdated) {
      this.load();
    }
  }

  private lineOf(
    key: string,
    socket: string,
    inside: string,
    reach: string,
    row: PublicationRow | null,
  ): Line {
    const offered = row === null ? [] : this.offeredOf(row);
    return {
      key,
      socket,
      inside,
      reach,
      row,
      site: row === null ? null : this.siteOf(row),
      publish: offered.find((entry) => entry.action.id === 'publish') ?? null,
      menu: offered.filter((entry) => entry.action.id !== 'publish'),
    };
  }

  private offeredOf(row: PublicationRow): Offered[] {
    const descriptor = this.published()?.descriptor;
    if (descriptor === undefined) {
      return [];
    }
    const scope = { principal: null, params: { container: this.page().id } };
    return PUBLICATION_ACTIONS.flatMap(({ id, allowed }) => {
      const action = actionOf(descriptor, id);
      if (action === null || !row[allowed] || isHidden(action, { ...row }, scope)) {
        return [];
      }
      const label = this.runner.label({ descriptor, action });
      return [{ action, label, icon: iconOf(action) }];
    });
  }

  private siteOf(row: PublicationRow): Site | null {
    const { domain, url, note } = row;
    if (domain === null) {
      return null;
    }
    if (note !== null) {
      return { domain, url, detail: note, isWarning: true };
    }
    return {
      domain,
      url,
      detail: this.certificateOf(row),
      isWarning: row.certificate === 'failed',
    };
  }

  private certificateOf({ certificate, certificateUntil }: PublicationRow): string {
    switch (certificate) {
      case 'issued':
        return certificateUntil === null
          ? ''
          : this.t(KEYS.certificateUntil, {
              date: this.dates.format(certificateUntil, {
                month: 'short',
                day: 'numeric',
                year: 'numeric',
              }),
            });
      case 'pending':
        return this.t(KEYS.certificatePending);
      case 'none':
        return this.t(KEYS.certificateNone);
      case 'failed':
        return this.t(KEYS.certificateFailed);
      default:
        return '';
    }
  }
}
