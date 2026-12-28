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
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import { KEYS as CONTAINER_KEYS } from '../container/container';
import {
  LOOPBACK,
  PUBLICATION_STYLES,
  Publications,
  type ShownPublication,
} from '../container/publications';
import { TABLE_STYLES } from '../container/table.styles';
import { KEYS, type StackDetail } from './stack';

interface AddressLine extends ShownPublication {
  key: string;
  service: string;
  inside: string;
  reach: string;
  mark: string | null;
}

@Component({
  selector: 'keel-containers-stack-addresses',
  imports: [
    PhxButtonComponent,
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (lines().length || failure()) {
      <phx-panel class="addresses" [title]="t(keys.addressesTitle)">
        @if (lines().length) {
          <table>
            <thead>
              <tr>
                <th>{{ t(keys.addressesService) }}</th>
                <th>{{ t(containerKeys.openTo) }}</th>
                <td></td>
              </tr>
            </thead>
            <tbody>
              @for (line of lines(); track line.key) {
                <tr [attr.data-row]="line.key">
                  <td>
                    {{ line.service }}
                    <span class="detail">{{ line.inside }}</span>
                  </td>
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
                      @if (line.mark; as mark) {
                        <span class="detail">{{ mark }}</span>
                      }
                    }
                  </td>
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
                          [label]="t(containerKeys.addressActions)"
                          [title]="t(containerKeys.addressActions)"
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
                          [label]="t(containerKeys.addressActions)"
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
                </tr>
              }
            </tbody>
          </table>
        }
        @if (failure(); as error) {
          <div class="unread">
            <span>{{ t(containerKeys.publicationsUnread, { reason: describe(error) }) }}</span>
            <button phxButton type="button" class="again" (click)="load()">{{ t(retry) }}</button>
          </div>
        }
      </phx-panel>
    }
  `,
  styles: [
    TABLE_STYLES,
    PUBLICATION_STYLES,
    `
      :host {
        display: contents;
      }
      phx-panel {
        display: block;
        min-width: 0;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class StackAddressesComponent {
  readonly detail = input.required<StackDetail>();

  private readonly i18n = inject(KeelI18n);
  private readonly publications = new Publications(() => ({
    server: this.detail().server,
    project: this.detail().name,
  }));

  protected readonly failure = this.publications.failure;
  protected readonly acting = this.publications.acting;

  protected readonly keys = KEYS;
  protected readonly containerKeys = CONTAINER_KEYS;
  protected readonly retry = RETRY_KEY;

  protected readonly lines = computed<AddressLine[]>(() => {
    const members = new Map(this.detail().containers.map((member) => [member.id, member]));
    return (this.publications.published()?.rows ?? []).map((row) => {
      const member = members.get(row.container);
      const address = row.address ?? EMPTY_VALUE;
      const isLocal = address.startsWith(LOOPBACK);
      return {
        key: row.id,
        service: member?.service ?? member?.name ?? row.containerName,
        inside: row.port,
        reach: isLocal ? this.t(KEYS.serverOnly) : address,
        mark: !isLocal && row.forWebsites ? this.t(CONTAINER_KEYS.reachPanel) : null,
        ...this.publications.shownOf(row),
      };
    });
  });

  load(): void {
    this.publications.load();
  }

  protected act(action: Action, line: AddressLine): Promise<void> {
    return this.publications.act(action, line);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }
}
