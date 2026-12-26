import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KEYS, type AccountView } from './cluster';
import { accessRows, accountNote } from './format';

@Component({
  selector: 'keel-kube-access',
  template: `
    @if (account(); as account) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.mayAccess) }}</th>
            <th scope="col">{{ t(keys.mayAllowed) }}</th>
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row.id) {
            <tr [attr.data-row]="row.id">
              <td>{{ row.label }}</td>
              <td class="allowed">
                <span class="state" [attr.data-tone]="row.allowed ? 'success' : 'muted'">
                  {{ t(row.allowed ? keys.yes : keys.no) }}
                </span>
              </td>
            </tr>
          }
        </tbody>
      </table>
      <div class="none note">{{ note() }}</div>
    } @else {
      <p class="none unread">{{ t(keys.noRights) }}</p>
    }
    @if (change()) {
      <div class="more">
        <button type="button" class="link change-access" (click)="accessOpened.emit()">
          {{ t(keys.changeAccess) }}
        </button>
      </div>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    .allowed {
      white-space: nowrap;
    }
    .none.note,
    .more {
      margin: 12px 0 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAccessComponent {
  readonly account = input.required<AccountView | null>();
  readonly change = input(false);

  readonly accessOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly rows = computed(() => {
    const account = this.account();
    return account === null ? [] : accessRows(account, this.dates.locale(), this.translate);
  });
  protected readonly note = computed(() => {
    const account = this.account();
    return account === null ? '' : accountNote(account, this.translate);
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
