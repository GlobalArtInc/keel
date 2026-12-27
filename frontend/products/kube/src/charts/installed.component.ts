import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { EMPTY_VALUE } from '@globalart/keel/renderer';
import { PhxBadgeComponent } from '@globalart/phoenix-ui';
import { MANAGER_PREFIX } from '../cluster-connect/connect';
import { CHART_KEYS, type InstalledRelease } from './chart';

@Component({
  selector: 'keel-kube-chart-installed',
  imports: [PhxBadgeComponent],
  template: `
    @if (releases().length) {
      <table [attr.aria-label]="label()">
        <thead>
          <tr>
            <th scope="col">{{ t(keys.release) }}</th>
            <th scope="col">{{ t(keys.namespace) }}</th>
            <th scope="col">{{ t(keys.version) }}</th>
            <th scope="col">{{ t(keys.newVersion) }}</th>
            <th scope="col">{{ t(keys.managedBy) }}</th>
          </tr>
        </thead>
        <tbody>
          @for (row of releases(); track row.namespace + '/' + row.release) {
            <tr [attr.data-release]="row.release">
              <td>{{ row.release }}</td>
              <td [attr.data-label]="t(keys.namespace)">{{ row.namespace }}</td>
              <td [attr.data-label]="t(keys.version)">{{ row.version ?? empty }}</td>
              <td [attr.data-label]="t(keys.newVersion)">
                @switch (row.state) {
                  @case ('outdated') {
                    <span class="state" data-tone="warning">{{ row.newest ?? empty }}</span>
                  }
                  @case ('newest') {
                    <span class="state" data-tone="success">{{ t(keys.newest) }}</span>
                  }
                  @case ('unknown') {
                    {{ empty }}
                  }
                }
              </td>
              <td [attr.data-label]="t(keys.managedBy)">
                @if (row.managedBy; as manager) {
                  <phx-badge color="info">{{ t(managerPrefix + manager) }}</phx-badge>
                } @else {
                  {{ empty }}
                }
              </td>
            </tr>
          }
        </tbody>
      </table>
      @if (underFlux()) {
        <p class="none flux-note">{{ t(keys.fluxNote, { releases: underFlux() }) }}</p>
      }
    } @else if (unread() === 0) {
      <p class="none absent">
        {{ t(absent()) }}
      </p>
    }
    @if (unread() > 0) {
      <p class="none unread">
        {{ t(unread() === 1 ? keys.unreadOne : keys.unread, { count: unread() }) }}
      </p>
    }
  `,
  styles: `
    phx-badge {
      font: var(--phx-text-14);
    }
    .flux-note,
    table ~ .unread {
      margin-top: 12px;
    }
  `,
  styleUrls: ['../shared/table.css', '../shared/stacked.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartInstalledComponent {
  readonly releases = input.required<readonly InstalledRelease[]>();
  readonly unread = input.required<number>();
  readonly everywhere = input.required<boolean>();
  readonly chosen = input.required<boolean>();
  readonly label = input.required<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = CHART_KEYS;
  protected readonly empty = EMPTY_VALUE;
  protected readonly managerPrefix = MANAGER_PREFIX;

  protected readonly absent = computed(() => {
    if (this.chosen()) {
      return CHART_KEYS.notInstalledWhereChosen;
    }
    return this.everywhere() ? CHART_KEYS.notInstalled : CHART_KEYS.notInstalledWhereRead;
  });

  protected readonly underFlux = computed(() =>
    this.releases()
      .filter((row) => row.managedBy === 'flux' && row.state === 'outdated')
      .map((row) => row.title)
      .join(', '),
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
