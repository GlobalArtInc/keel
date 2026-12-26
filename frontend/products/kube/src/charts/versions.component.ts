import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { EMPTY_VALUE } from '@globalart/keel/renderer';
import { CHART_KEYS, FIRST_VERSIONS, publishedText, type ChartVersion } from './chart';

@Component({
  selector: 'keel-kube-chart-versions',
  template: `
    <table [attr.aria-label]="t(keys.versions)">
      <thead>
        <tr>
          <th scope="col">{{ t(keys.version) }}</th>
          <th scope="col">{{ t(keys.appVersion) }}</th>
          @if (installed()) {
            <th scope="col">{{ t(keys.installedAs) }}</th>
          }
          <th scope="col" class="number">{{ t(keys.published) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (row of shown(); track row.version) {
          <tr [attr.data-version]="row.version">
            <td>{{ row.version }}</td>
            <td>{{ row.appVersion ?? empty }}</td>
            @if (installed()) {
              <td>{{ row.releases.length ? row.releases.join(', ') : empty }}</td>
            }
            <td class="number">{{ published(row.createdAt) }}</td>
          </tr>
        }
      </tbody>
    </table>
    @if (versions().length > first) {
      <p class="more">
        <button type="button" class="link all" [attr.aria-expanded]="all()" (click)="toggle()">
          {{ all() ? t(keys.showFewer) : t(keys.showAll, { count: versions().length }) }}
        </button>
      </p>
    }
    @if (cut()) {
      <p class="none cut">{{ t(keys.cut, { count: versions().length }) }}</p>
    }
  `,
  styles: `
    .more,
    .cut {
      margin: 12px 0 0;
      font: var(--phx-text-14);
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartVersionsComponent {
  readonly versions = input.required<readonly ChartVersion[]>();
  readonly cut = input.required<boolean>();
  readonly installed = input.required<boolean>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = CHART_KEYS;
  protected readonly empty = EMPTY_VALUE;
  protected readonly first = FIRST_VERSIONS;

  protected readonly all = signal(false);
  protected readonly shown = computed(() =>
    this.all() ? this.versions() : this.versions().slice(0, FIRST_VERSIONS),
  );

  protected toggle(): void {
    this.all.update((all) => !all);
  }

  protected published(createdAt: string | null): string {
    return publishedText(createdAt, this.dates);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
