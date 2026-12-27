import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { RETRY_KEY, columnLabel, describeError } from '@globalart/keel/renderer';
import {
  PhxButtonComponent,
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconButtonComponent,
} from '@globalart/phoenix-ui';
import { ContainersCardComponent } from './card.component';
import { KEYS, REMOVE_ACTION, bytes, type ContainerPage, type FileRow } from './container';
import { Files, PUBLICATION_STYLES, type Offered } from './publications';
import { TABLE_STYLES } from './table.styles';

interface Line {
  row: FileRow;
  size: string;
  menu: Offered[];
}

interface Headings {
  target: string;
  size: string;
}

@Component({
  selector: 'keel-containers-files',
  imports: [
    ContainersCardComponent,
    PhxButtonComponent,
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxIconButtonComponent,
  ],
  template: `
    @if (lines().length || page().canChangeFiles || failure()) {
      <keel-containers-card class="files" [heading]="t(keys.files)">
        @if (lines().length) {
          <table>
            <thead>
              <tr>
                <th>{{ headings().target }}</th>
                <th class="number">{{ headings().size }}</th>
                @if (equipped()) {
                  <td></td>
                }
              </tr>
            </thead>
            <tbody>
              @for (line of lines(); track line.row.id) {
                <tr [attr.data-file]="line.row.name">
                  <td>
                    <span class="path">{{ line.row.target }}</span>
                    <span class="detail">{{ line.row.name }}</span>
                  </td>
                  <td class="number size" [class.muted]="line.row.secret">{{ line.size }}</td>
                  @if (equipped()) {
                    <td class="actions">
                      <div class="tools">
                        @if (line.menu.length) {
                          <button
                            phxIconButton
                            type="button"
                            class="more"
                            icon="ellipsis-vertical"
                            size="small"
                            [label]="t(keys.fileActions, { name: line.row.name })"
                            [title]="t(keys.fileActions, { name: line.row.name })"
                            [active]="menu.open()"
                            [disabled]="acting() !== null"
                            [loading]="acting() === line.row.id"
                            [phxDropdownTrigger]="menu"
                          ></button>
                          <phx-dropdown
                            #menu
                            menu
                            align="end"
                            mobileSheet
                            [label]="t(keys.fileActions, { name: line.row.name })"
                          >
                            @for (entry of line.menu; track entry.action.id) {
                              <phx-dropdown-item
                                [icon]="entry.icon"
                                [appearance]="entry.action.id === removing ? 'danger' : 'default'"
                                [attr.data-action]="entry.action.id"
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
          @if (page().project !== null) {
            <span class="none in-stack">{{ t(keys.filesInStack) }}</span>
          }
        } @else if (read()) {
          <span class="none">{{ t(keys.noFiles) }}</span>
        }
        @if (page().canChangeFiles) {
          @if (addition(); as entry) {
            <button
              phxButton
              type="button"
              class="add"
              [icon]="entry.icon"
              [attr.data-action]="entry.action.id"
              [disabled]="acting() !== null"
              (click)="add(entry)"
            >
              {{ entry.label }}
            </button>
          }
        }
        @if (failure(); as error) {
          <div class="unread">
            <span>{{ describe(error) }}</span>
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
      .path {
        font-family: var(--phx-font-mono);
      }
      .number {
        text-align: right;
      }
      .size {
        white-space: nowrap;
      }
      .muted,
      .none {
        color: var(--phx-ink-muted);
      }
      .add {
        align-self: flex-start;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ContainersFilesComponent {
  readonly page = input.required<ContainerPage>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly files = new Files(() => ({ container: this.page().id }));

  protected readonly failure = this.files.failure;
  protected readonly acting = this.files.acting;
  protected readonly addition = computed(() => this.files.addition());
  protected readonly read = computed(() => this.files.listed() !== null);

  protected readonly keys = KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly removing = REMOVE_ACTION;

  protected readonly headings = computed<Headings>(() => {
    const descriptor = this.files.listed()?.descriptor;
    const messages = this.i18n.messages();
    return descriptor === undefined
      ? { target: '', size: '' }
      : {
          target: columnLabel(descriptor, 'target', messages),
          size: columnLabel(descriptor, 'size', messages),
        };
  });

  protected readonly lines = computed<Line[]>(() =>
    (this.files.listed()?.rows ?? []).map((row) => ({
      row,
      size: this.sizeOf(row),
      menu: this.files.offeredOn(row),
    })),
  );

  protected readonly equipped = computed(() => this.lines().some((line) => line.menu.length > 0));

  load(): void {
    this.files.load();
  }

  protected choose(entry: Offered, line: Line): Promise<void> {
    return this.files.act(entry.action, line.row);
  }

  protected add(entry: Offered): Promise<void> {
    return this.files.add(entry.action);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private sizeOf({ secret, size }: FileRow): string {
    if (secret) {
      return this.t(KEYS.hidden);
    }
    return size === null ? '' : bytes(size, this.dates.locale());
  }
}
