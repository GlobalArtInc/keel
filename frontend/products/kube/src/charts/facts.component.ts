import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { EMPTY_VALUE } from '@globalart/keel/renderer';
import { PhxIconComponent } from '@globalart/phoenix-ui';
import { CHART_KEYS, homeLink, publishedText, type ChartPage } from './chart';

@Component({
  selector: 'keel-kube-chart-facts',
  imports: [PhxIconComponent],
  template: `
    <dl class="facts">
      <div>
        <dt>{{ t(keys.repository) }}</dt>
        <dd data-row="repository">
          @if (linked()) {
            <button type="button" class="link" (click)="opened.emit()">
              {{ page().repository.name }}
            </button>
          } @else {
            <span>{{ page().repository.name }}</span>
          }
        </dd>
      </div>
      <div>
        <dt>{{ t(keys.newestVersion) }}</dt>
        <dd data-row="newest">{{ newest() }}</dd>
      </div>
      <div>
        <dt>{{ t(keys.appVersion) }}</dt>
        <dd data-row="appVersion">{{ page().chart.appVersion ?? empty }}</dd>
      </div>
      <div>
        <dt>{{ t(keys.kubeVersion) }}</dt>
        <dd data-row="kubeVersion">{{ page().chart.kubeVersion ?? empty }}</dd>
      </div>
      <div>
        <dt>{{ t(keys.home) }}</dt>
        <dd data-row="home">
          @if (home(); as link) {
            <a class="link home" target="_blank" rel="noopener noreferrer" [href]="link.href">
              {{ link.host }}
              <phx-icon name="external-link" aria-hidden="true" />
            </a>
          } @else {
            <span>{{ empty }}</span>
          }
        </dd>
      </div>
    </dl>
  `,
  styles: `
    .facts {
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .link {
      align-self: flex-start;
    }
    a.home {
      display: inline-flex;
      gap: 6px;
      align-items: center;
      text-decoration: none;
    }
  `,
  styleUrls: ['../shared/table.css', '../shared/facts.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeChartFactsComponent {
  readonly page = input.required<ChartPage>();
  readonly linked = input.required<boolean>();

  readonly opened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = CHART_KEYS;
  protected readonly empty = EMPTY_VALUE;

  protected readonly home = computed(() => homeLink(this.page().chart.home));
  protected readonly newest = computed(() => {
    const { chart, versions } = this.page();
    const createdAt = versions.find((row) => row.version === chart.version)?.createdAt;
    return createdAt
      ? this.i18n.t(CHART_KEYS.publishedOn, {
          version: chart.version,
          date: publishedText(createdAt, this.dates),
        })
      : chart.version;
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
