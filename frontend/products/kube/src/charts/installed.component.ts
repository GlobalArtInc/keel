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
              <td>{{ row.namespace }}</td>
              <td>{{ row.version ?? empty }}</td>
              <td>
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
              <td>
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
    } @else {
      <p class="none">{{ t(keys.notInstalled) }}</p>
    }
  `,
  styles: `
    phx-badge {
      font: var(--phx-text-14);
    }
    .flux-note {
      margin-top: 12px;
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartInstalledComponent {
  readonly releases = input.required<readonly InstalledRelease[]>();
  readonly label = input.required<string>();

  private readonly i18n = inject(KeelI18n);

  protected readonly keys = CHART_KEYS;
  protected readonly empty = EMPTY_VALUE;
  protected readonly managerPrefix = MANAGER_PREFIX;

  protected readonly underFlux = computed(() =>
    this.releases()
      .filter((row) => row.managedBy === 'flux' && row.state === 'outdated')
      .map((row) => row.release)
      .join(', '),
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
