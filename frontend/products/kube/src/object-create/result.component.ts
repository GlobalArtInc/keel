import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { Opening } from '../object/object';
import { CREATE_KEYS, resultRow, type MadeObject } from './create';

@Component({
  selector: 'keel-kube-create-result',
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col" class="object">{{ t(keys.object) }}</th>
          <th scope="col" class="namespace">{{ t(keys.namespaceColumn) }}</th>
          <th scope="col" class="outcome">{{ t(keys.result) }}</th>
          <th scope="col">{{ t(keys.details) }}</th>
          <td class="action"></td>
        </tr>
      </thead>
      <tbody>
        @for (row of rows(); track $index) {
          <tr [attr.data-line]="row.line">
            <td>
              @if (row.open; as target) {
                <button type="button" class="link name" (click)="opened.emit(target)">
                  {{ row.title }}
                </button>
              } @else {
                {{ row.title }}
              }
            </td>
            <td [attr.data-label]="t(keys.namespaceColumn)">{{ row.namespace ?? '—' }}</td>
            <td [attr.data-label]="t(keys.result)">
              <span class="state" [attr.data-tone]="row.tone">{{ row.status }}</span>
            </td>
            <td
              class="details"
              [class.muted]="row.muted"
              [attr.data-label]="row.notes.length ? t(keys.details) : null"
            >
              @for (note of row.notes; track $index) {
                <span class="note">
                  @if (note.path) {
                    <code>{{ note.path }}</code>
                  }
                  {{ note.text }}
                </span>
              }
            </td>
            <td class="number">
              @if (row.open; as target) {
                <button
                  type="button"
                  class="link open"
                  [attr.aria-label]="openLabel(row.title)"
                  (click)="opened.emit(target)"
                >
                  {{ t(keys.open) }}
                </button>
              }
            </td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  styles: `
    .object {
      width: 25%;
    }
    .namespace {
      width: 12%;
    }
    .outcome {
      width: 15%;
    }
    .action {
      width: 72px;
    }
    .note {
      display: block;
    }
    .muted {
      color: var(--phx-ink-muted);
    }
    code {
      display: block;
      font: var(--phx-mono-14);
    }
    @container (max-width: 520px) {
      td:empty {
        display: none;
      }
      .number {
        text-align: left;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCreateResultComponent {
  readonly objects = input.required<readonly MadeObject[]>();

  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = CREATE_KEYS;

  protected readonly rows = computed(() =>
    this.objects().map((object) => resultRow(object, (key, params) => this.i18n.t(key, params))),
  );

  protected openLabel(name: string): string {
    return this.i18n.t(CREATE_KEYS.openNamed, { name });
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
