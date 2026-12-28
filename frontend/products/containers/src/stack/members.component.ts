import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KeelNavigation } from '@globalart/keel/renderer';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import {
  CONTAINER_GET,
  STATUS_TONES,
  amount,
  bytes,
  type ContainerStatus,
} from '../container/container';
import { KEYS, type StackMember } from './stack';

@Component({
  selector: 'keel-containers-stack-members',
  imports: [PhxPanelComponent],
  template: `
    <phx-panel [title]="t(keys.membersTitle)">
      @if (members().length === 0) {
        <p class="empty">{{ t(keys.membersEmpty) }}</p>
      } @else {
        <table>
          <thead>
            <tr>
              <th scope="col">{{ t(keys.memberName) }}</th>
              <th scope="col">{{ t(keys.memberState) }}</th>
              <th scope="col" class="number">{{ t(keys.memberCpu) }}</th>
              <th scope="col" class="number">{{ t(keys.memberMemory) }}</th>
            </tr>
          </thead>
          <tbody>
            @for (member of members(); track member.id) {
              <tr>
                <td>
                  <a [href]="url(member)" (click)="open($event, member)">{{ member.name }}</a>
                </td>
                <td>
                  <span class="status" [attr.data-tone]="tone(member)">{{
                    t('containers.container.status.' + member.status)
                  }}</span>
                </td>
                <td class="number">{{ cpu(member) }}</td>
                <td class="number">{{ memory(member) }}</td>
              </tr>
            }
          </tbody>
        </table>
      }
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
    }
    .empty {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    table {
      width: 100%;
      border-collapse: collapse;
      font: var(--phx-text-14);
    }
    th {
      font-weight: 400;
      color: var(--phx-ink-muted);
      text-align: left;
    }
    th,
    td {
      padding: 6px 8px 6px 0;
      overflow-wrap: anywhere;
    }
    a {
      color: var(--phx-accent-text);
      text-decoration: none;
    }
    @media (hover: hover) {
      a:hover {
        text-decoration: underline;
      }
    }
    a:focus-visible {
      text-decoration: underline;
    }
    .number {
      text-align: right;
      white-space: nowrap;
    }
    .status {
      display: inline-flex;
      align-items: center;
      gap: 8px;
    }
    .status::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .status[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .status[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .status[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class StackMembersComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly navigation = inject(KeelNavigation);

  readonly members = input.required<readonly StackMember[]>();

  protected readonly keys = KEYS;

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected tone(member: StackMember): string {
    return STATUS_TONES[member.status as ContainerStatus] ?? 'muted';
  }

  protected cpu(member: StackMember): string {
    return member.cpu === null
      ? '—'
      : this.t(KEYS.memberCpuValue, { value: amount(member.cpu, this.dates.locale()) });
  }

  protected memory(member: StackMember): string {
    return member.memoryUsed === null ? '—' : bytes(member.memoryUsed, this.dates.locale());
  }

  protected url(member: StackMember): string {
    return this.navigation.url({ screen: CONTAINER_GET, params: { id: member.id } });
  }

  protected open(event: Event, member: StackMember): void {
    event.preventDefault();
    void this.navigation.object({ screen: CONTAINER_GET, params: { id: member.id } }, member.name);
  }
}
