import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import {
  PhxStatTilesComponent,
  type PhxStatNote,
  type PhxStatTile,
  type PhxStatTone,
} from '@globalart/phoenix-ui/stat';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { KubeCardComponent } from '../shared/card.component';
import { KubeLackingComponent } from '../shared/lacking.component';
import { OVERVIEW_KEYS, OverviewSource } from '../shared/overview';
import { KubeOverviewFrameComponent } from '../shared/overview-frame.component';
import { KubeFluxFailuresComponent } from './failures.component';
import { FLUX_KEYS, FLUX_OVERVIEW, type FluxCount, type FluxNote, type FluxPage } from './flux';
import { KubeFluxLatestComponent } from './latest.component';
import { KubeFluxSuspendedComponent } from './suspended.component';

const NOTES: readonly (readonly [FluxNote, PhxStatTone])[] = [
  ['failed', 'danger'],
  ['progressing', 'warning'],
  ['suspended', 'muted'],
];

@Component({
  selector: 'keel-kube-flux',
  imports: [
    KubeCardComponent,
    KubeFluxFailuresComponent,
    KubeFluxLatestComponent,
    KubeFluxSuspendedComponent,
    KubeLackingComponent,
    KubeOverviewFrameComponent,
    PhxStatTilesComponent,
  ],
  template: `
    <keel-kube-overview-frame [source]="source" [heading]="t(keys.title)">
      @if (source.content(); as page) {
        <phx-stat-tiles [tiles]="tiles()" (picked)="source.pickCount($event, page.counts)" />

        <keel-kube-card class="failures" [heading]="t(keys.failures)" [note]="source.narrowed()">
          @if (page.failures.length) {
            <keel-kube-flux-failures
              [rows]="page.failures"
              [linked]="source.linked()"
              (opened)="source.openObject($event)"
            />
            @if (page.failed > page.failures.length) {
              <p class="shown">{{ shownText(page.failures.length, page.failed) }}</p>
            }
          } @else {
            @if (!lacking().any) {
              <p class="good">{{ source.none(keys.noFailures, page.elsewhere) }}</p>
            }
          }
          @if (elsewhere(); as text) {
            <p class="shown elsewhere">{{ text }}</p>
          }
          @if (lacking().any) {
            <keel-kube-lacking
              [denied]="lacking().denied"
              [unread]="lacking().unread"
              [rights]="source.can(rightsScreen)"
              (opened)="source.openScreen(rightsScreen)"
            />
          }
        </keel-kube-card>

        <div class="board">
          <div class="columns">
            <div class="column">
              <keel-kube-card
                class="suspended"
                [heading]="t(keys.suspended)"
                [note]="source.narrowed()"
              >
                @if (page.suspended.length) {
                  <keel-kube-flux-suspended
                    [rows]="page.suspended"
                    [linked]="source.linked()"
                    (opened)="source.openObject($event)"
                  />
                  @if (suspendedTotal() > page.suspended.length) {
                    <p class="shown">{{ shownText(page.suspended.length, suspendedTotal()) }}</p>
                  }
                } @else {
                  @if (lacking().any) {
                    <keel-kube-lacking
                      [denied]="lacking().denied"
                      [unread]="lacking().unread"
                      [rights]="source.can(rightsScreen)"
                      (opened)="source.openScreen(rightsScreen)"
                    />
                  } @else {
                    <p class="good">{{ t(keys.noSuspended) }}</p>
                  }
                }
              </keel-kube-card>
            </div>
            <div class="column">
              <keel-kube-card class="latest" [heading]="t(keys.latest)" [note]="source.narrowed()">
                @if (page.latest.length) {
                  <keel-kube-flux-latest
                    [rows]="page.latest"
                    [linked]="source.linked()"
                    (opened)="source.openObject($event)"
                  />
                } @else {
                  @if (lacking().any) {
                    <keel-kube-lacking
                      [denied]="lacking().denied"
                      [unread]="lacking().unread"
                      [rights]="source.can(rightsScreen)"
                      (opened)="source.openScreen(rightsScreen)"
                    />
                  } @else {
                    @if (!page.appliedUnknown) {
                      <p class="good">{{ t(keys.noLatest) }}</p>
                    }
                  }
                }
                @if (page.appliedUnknown) {
                  <p class="shown unknown">{{ t(keys.unknownLatest) }}</p>
                }
              </keel-kube-card>
            </div>
          </div>
        </div>
      }
    </keel-kube-overview-frame>
  `,
  styleUrls: ['../shared/overview.css', '../shared/columns.css'],
  styles: `
    .board {
      container-type: inline-size;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeFluxComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly source = new OverviewSource<FluxPage>(FLUX_OVERVIEW);
  protected readonly keys = FLUX_KEYS;
  protected readonly rightsScreen = CLUSTER_RIGHTS;

  protected readonly tiles = computed<PhxStatTile[]>(() =>
    (this.source.content()?.counts ?? []).map((count) => ({
      id: count.kind,
      label: this.kindLabel(count.kind),
      value: this.i18n.t(FLUX_KEYS.ready, {
        ready: this.number(count.ready),
        total: this.number(count.total),
      }),
      notes: this.notes(count),
      href: this.source.screenHref(count.screen),
    })),
  );
  protected readonly lacking = computed(() => {
    const page = this.source.content();
    const denied = (page?.denied ?? []).map((part) => this.kindLabel(part));
    const unread = (page?.unread ?? []).map((part) => this.kindLabel(part));
    return { denied, unread, any: denied.length + unread.length > 0 };
  });
  protected readonly elsewhere = computed(() =>
    this.source.others(this.source.content()?.elsewhere),
  );
  protected readonly suspendedTotal = computed(() =>
    (this.source.content()?.counts ?? []).reduce((sum, count) => sum + count.suspended, 0),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected shownText(shown: number, total: number): string {
    return this.i18n.t(OVERVIEW_KEYS.shown, {
      shown: this.number(shown),
      total: this.number(total),
    });
  }

  private number(value: number): string {
    return new Intl.NumberFormat(this.dates.locale()).format(value);
  }

  private kindLabel(kind: string): string {
    const key = `${FLUX_KEYS.kind}.${kind}`;
    return this.i18n.has(key) ? this.i18n.t(key) : kind;
  }

  private notes(count: FluxCount): PhxStatNote[] {
    return NOTES.filter(([id]) => count[id] > 0).map(([id, tone]) => ({
      id,
      tone,
      text: this.i18n.t(`${FLUX_KEYS.count}.${id}`, { count: this.number(count[id]) }),
    }));
  }
}
