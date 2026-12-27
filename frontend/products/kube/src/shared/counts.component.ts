import { ChangeDetectionStrategy, Component, input, output } from '@angular/core';
import { PhxPanelComponent } from '@globalart/phoenix-ui';

export interface CountNote {
  id: string;
  text: string;
  tone: 'success' | 'warning' | 'danger' | 'muted';
}

export interface CountTile {
  id: string;
  label: string;
  value: string;
  notes: CountNote[];
  screen: string | null;
}

@Component({
  selector: 'keel-kube-counts',
  imports: [PhxPanelComponent],
  template: `
    <ul>
      @for (tile of tiles(); track tile.id) {
        <li [attr.data-count]="tile.id">
          <phx-panel padding="compact">
            @if (tile.screen; as screen) {
              <button type="button" class="tile" (click)="opened.emit(screen)">
                <span class="label">{{ tile.label }}</span>
                <span class="value">{{ tile.value }}</span>
                @for (note of tile.notes; track note.id) {
                  <span class="note" [attr.data-tone]="note.tone">{{ note.text }}</span>
                }
              </button>
            } @else {
              <span class="tile">
                <span class="label">{{ tile.label }}</span>
                <span class="value">{{ tile.value }}</span>
                @for (note of tile.notes; track note.id) {
                  <span class="note" [attr.data-tone]="note.tone">{{ note.text }}</span>
                }
              </span>
            }
          </phx-panel>
        </li>
      }
    </ul>
  `,
  styles: `
    ul {
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(min(100%, 160px), 1fr));
      gap: 16px;
      padding: 0;
      margin: 0;
      list-style: none;
    }
    li {
      display: grid;
      min-width: 0;
    }
    .tile {
      display: flex;
      flex-direction: column;
      gap: 4px;
      align-items: flex-start;
      width: 100%;
      padding: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      text-align: left;
      overflow-wrap: anywhere;
      background: none;
      border: 0;
    }
    button.tile {
      cursor: pointer;
    }
    button.tile .label {
      color: var(--phx-accent-text);
    }
    button.tile:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .label {
      color: var(--phx-ink-muted);
    }
    .value {
      font: var(--phx-heading-18);
    }
    .note::before {
      display: inline-block;
      width: 8px;
      height: 8px;
      margin-right: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .note[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .note[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .note[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCountsComponent {
  readonly tiles = input.required<readonly CountTile[]>();

  readonly opened = output<string>();
}
