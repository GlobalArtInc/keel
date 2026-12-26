import { ChangeDetectionStrategy, Component, input, output } from '@angular/core';
import { PhxTooltipDirective } from '@globalart/phoenix-ui';
import type { Column, Detail, Row } from './format';
import type { Opening } from './object';

@Component({
  selector: 'keel-kube-object-table',
  imports: [PhxTooltipDirective],
  template: `
    <table>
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
              <td [class.number]="columns()[$index].number" [class.wide]="columns()[$index].wide">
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
          <dt>{{ detail.label }}</dt>
          <dd [attr.data-detail]="detail.id">
            <span [attr.tabindex]="detail.hint ? 0 : null" [phxTooltip]="detail.hint ?? ''">
              {{ detail.text }}
            </span>
          </dd>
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
      border-top: 1px solid var(--phx-line);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectTableComponent {
  readonly columns = input.required<readonly Column[]>();
  readonly rows = input.required<readonly Row[]>();
  readonly details = input<readonly Detail[]>([]);

  readonly opened = output<Opening>();
}
