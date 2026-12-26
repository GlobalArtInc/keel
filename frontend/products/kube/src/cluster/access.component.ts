import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import type { Tone } from '../workload/workload';
import { KEYS, type AccountView } from './cluster';
import { accessRows, accountNote, type AccessState } from './format';

@Component({
  selector: 'keel-kube-access',
  imports: [PhxButtonComponent],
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
                <span class="state" [attr.data-tone]="states[row.state].tone">
                  {{ t(states[row.state].key) }}
                </span>
              </td>
            </tr>
          }
        </tbody>
      </table>
      <div class="none note">{{ note() }}</div>
      @if (outdated()) {
        <div class="outdated">
          <p class="none">{{ t(keys.outdated) }}</p>
          @if (rights()) {
            <button phxButton type="button" class="update-rights" (click)="rightsOpened.emit()">
              {{ t(keys.updateRights) }}
            </button>
          }
        </div>
      }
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
      overflow-wrap: normal;
    }
    .none.note,
    .outdated,
    .more {
      margin: 12px 0 0;
    }
    .outdated {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-items: flex-start;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAccessComponent {
  readonly account = input.required<AccountView | null>();
  readonly change = input(false);
  readonly rights = input(false);

  readonly accessOpened = output<void>();
  readonly rightsOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;
  protected readonly states: Readonly<Record<AccessState, { key: string; tone: Tone }>> = {
    yes: { key: KEYS.yes, tone: 'success' },
    waiting: { key: KEYS.waiting, tone: 'warning' },
    refused: { key: KEYS.refused, tone: 'warning' },
    unchecked: { key: KEYS.unchecked, tone: 'muted' },
    extra: { key: KEYS.extra, tone: 'warning' },
    no: { key: KEYS.no, tone: 'muted' },
  };

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  protected readonly rows = computed(() => {
    const account = this.account();
    return account === null ? [] : accessRows(account, this.dates.locale(), this.translate);
  });
  protected readonly outdated = computed(
    () =>
      this.account()?.own === true &&
      this.rows().some(({ state }) => state === 'waiting' || state === 'extra'),
  );
  protected readonly note = computed(() => {
    const account = this.account();
    return account === null ? '' : accountNote(account, this.translate);
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
