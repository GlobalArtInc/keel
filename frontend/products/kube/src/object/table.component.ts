import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { PhxTooltipDirective } from '@globalart/phoenix-ui';
import type { Column, Detail, Row } from './format';
import type { Opening } from './object';

@Component({
  selector: 'keel-kube-object-table',
  imports: [PhxTooltipDirective],
  template: `
    <table [class.stacks]="stacks()">
      <thead>
        <tr>
          @for (column of columns(); track $index) {
            <th scope="col" [class.number]="column.number" [class.wide]="column.wide">
              {{ column.label }}
            </th>
          }
        </tr>
      </thead>
      <tbody>
        @for (row of rows(); track $index) {
          <tr [attr.data-row]="row.id">
            @for (cell of row.cells; track $index) {
              <td
                [class.number]="columns()[$index].number"
                [class.wide]="columns()[$index].wide"
                [class.whole]="columns()[$index].whole"
                [attr.data-label]="$index ? columns()[$index].label : null"
              >
                @if (cell.open; as open) {
                  <button type="button" class="link" (click)="opened.emit(open)">
                    {{ cell.text }}
                  </button>
                } @else {
                  <span
                    [class.state]="cell.tone"
                    [class.mono]="cell.mono"
                    [attr.data-tone]="cell.tone"
                    [attr.tabindex]="cell.hint ? 0 : null"
                    [phxTooltip]="cell.hint ?? ''"
                  >
                    {{ cell.text }}
                  </span>
                }
                @for (note of cell.notes; track $index) {
                  <span
                    class="note"
                    [attr.tabindex]="note.hint ? 0 : null"
                    [phxTooltip]="note.hint ?? ''"
                  >
                    {{ note.text }}
                  </span>
                }
              </td>
            }
          </tr>
        }
      </tbody>
    </table>
    @if (details().length) {
      <dl class="facts">
        @for (detail of details(); track detail.id) {
          <div>
            <dt>{{ detail.label }}</dt>
            <dd [attr.data-detail]="detail.id">
              <span [attr.tabindex]="detail.hint ? 0 : null" [phxTooltip]="detail.hint ?? ''">
                {{ detail.text }}
              </span>
            </dd>
          </div>
        }
      </dl>
    }
  `,
  styleUrls: ['../shared/table.css', '../shared/facts.css'],
  styles: `
    .mono {
      font-family: var(--phx-font-mono);
    }
    .state {
      display: inline-flex;
      align-items: baseline;
      overflow-wrap: normal;
    }
    .state::before {
      flex: none;
    }
    span[tabindex]:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .note {
      display: block;
      white-space: normal;
      color: var(--phx-ink-muted);
    }
    .facts {
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
      padding-top: 12px;
      border-top: 1px solid var(--phx-line);
    }
    .whole {
      overflow-wrap: normal;
    }
    @media (max-width: 640px) {
      th.number {
        white-space: normal;
      }
      table.stacks,
      .stacks tbody,
      .stacks tr,
      .stacks td {
        display: block;
      }
      .stacks thead {
        position: absolute;
        width: 1px;
        height: 1px;
        overflow: hidden;
        clip-path: inset(50%);
      }
      .stacks tr {
        padding: 10px 0;
        border-bottom: 1px solid var(--phx-line);
      }
      .stacks tr:first-child {
        padding-top: 0;
      }
      .stacks tr:last-child {
        padding-bottom: 0;
        border-bottom: 0;
      }
      .stacks td {
        padding: 2px 0;
        text-align: left;
        border-bottom: 0;
      }
      .stacks td[data-label]::before {
        color: var(--phx-ink-muted);
        content: attr(data-label) ': ';
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectTableComponent {
  readonly columns = input.required<readonly Column[]>();
  readonly rows = input.required<readonly Row[]>();
  readonly details = input<readonly Detail[]>([]);

  readonly opened = output<Opening>();

  protected readonly stacks = computed(() => this.columns().some((column) => column.lead));
}
