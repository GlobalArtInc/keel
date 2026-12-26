import { ChangeDetectionStrategy, Component, input, output } from '@angular/core';
import type { Column, Row } from './format';
import type { Opening } from './object';

@Component({
  selector: 'keel-kube-object-table',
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
                  >
                    {{ cell.text }}
                  </span>
                }
                @for (note of cell.notes; track $index) {
                  <span class="note">{{ note }}</span>
                }
              </td>
            }
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrl: '../shared/table.css',
  styles: `
    .mono {
      font-family: var(--phx-font-mono);
    }
    .note {
      display: block;
      white-space: normal;
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectTableComponent {
  readonly columns = input.required<readonly Column[]>();
  readonly rows = input.required<readonly Row[]>();

  readonly opened = output<Opening>();
}
