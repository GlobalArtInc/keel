import {
  ChangeDetectionStrategy,
  Component,
  booleanAttribute,
  computed,
  inject,
  input,
  output,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxIconButtonComponent } from '@globalart/phoenix-ui';
import { bytes, podState } from './format';
import { KEYS, type PodView } from './workload';

@Component({
  selector: 'keel-kube-pods',
  imports: [PhxIconButtonComponent],
  template: `
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.pod) }}</th>
            <th scope="col">{{ t(keys.state) }}</th>
            <th scope="col" class="wide">{{ t(keys.node) }}</th>
            @if (withMemory()) {
              <th scope="col" class="number">{{ t(keys.memory) }}</th>
            }
            <th scope="col" class="number wide">{{ t(keys.restarts) }}</th>
            @if (removable()) {
              <td></td>
            }
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row.pod.uid) {
            <tr [attr.data-pod]="row.pod.name">
              <td>
                <button type="button" class="link" (click)="opened.emit(row.pod)">
                  {{ row.pod.name }}
                </button>
              </td>
              <td>
                <span class="state" [attr.data-tone]="row.state.tone">{{ row.state.text }}</span>
              </td>
              <td class="wide">{{ row.pod.node }}</td>
              @if (withMemory()) {
                <td class="number">{{ row.memory }}</td>
              }
              <td class="number wide">{{ row.pod.restarts }}</td>
              @if (removable()) {
                <td class="number">
                  <button
                    phxIconButton="tonal"
                    type="button"
                    icon="trash-2"
                    class="remove"
                    [label]="t(keys.deletePod, { pod: row.pod.name })"
                    [title]="t(keys.deletePod, { pod: row.pod.name })"
                    [disabled]="busy()"
                    (click)="removed.emit(row.pod)"
                  ></button>
                </td>
              }
            </tr>
          }
        </tbody>
      </table>
    } @else {
      <p class="none">{{ t(keys.noPods) }}</p>
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubePodsComponent {
  readonly pods = input.required<readonly PodView[]>();
  readonly withMemory = input(true, { transform: booleanAttribute });
  readonly removable = input(false, { transform: booleanAttribute });
  readonly busy = input(false, { transform: booleanAttribute });

  readonly opened = output<PodView>();
  readonly removed = output<PodView>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;

  protected readonly rows = computed(() =>
    this.pods().map((pod) => ({
      pod,
      state: podState(pod, (key, params) => this.i18n.t(key, params)),
      memory: pod.memory === null ? '—' : bytes(pod.memory, this.dates.locale()),
    })),
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
