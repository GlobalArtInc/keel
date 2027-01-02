import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import {
  PhxStatTilesComponent,
  type PhxStatNote,
  type PhxStatTile,
  type PhxStatTone,
} from '@globalart/phoenix-ui/stat';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import type { Missing } from '../cluster/cluster';
import { CLUSTER_RIGHTS } from '../rights/rights';
import { KubeCardComponent } from '../shared/card.component';
import { KubeLackingComponent } from '../shared/lacking.component';
import { OVERVIEW_KEYS, OverviewSource } from '../shared/overview';
import { KubeOverviewFrameComponent } from '../shared/overview-frame.component';
import { KubeAttentionComponent } from './attention.component';
import {
  AUTOSCALING_KEYS,
  AUTOSCALING_OVERVIEW,
  PENDING_POD_LIST,
  PODS_PART,
  type AutoscalerCount,
  type AutoscalerState,
  type AutoscalingPage,
} from './autoscaling';
import { KubePendingPodsComponent } from './pending.component';

const NOTES: readonly (readonly [AutoscalerState, PhxStatTone])[] = [
  ['limited', 'warning'],
  ['broken', 'danger'],
  ['paused', 'muted'],
];

@Component({
  selector: 'keel-kube-autoscaling',
  imports: [
    KubeAttentionComponent,
    KubeCardComponent,
    KubeLackingComponent,
    KubeOverviewFrameComponent,
    KubePendingPodsComponent,
    KubeUnavailableComponent,
    PhxStatTilesComponent,
  ],
  template: `
    <keel-kube-overview-frame [source]="source" [heading]="t(keys.title)">
      @if (source.content(); as page) {
        <phx-stat-tiles [tiles]="tiles()" (picked)="source.pickCount($event, page.counts)" />

        <keel-kube-card class="attention" [heading]="t(keys.attention)" [note]="source.narrowed()">
          @if (page.attention.length) {
            <keel-kube-attention
              [rows]="page.attention"
              [linked]="source.linked()"
              (opened)="source.openObject($event)"
            />
          } @else {
            @if (!lacking().any) {
              <p class="good">{{ source.none(keys.nothing, page.elsewhere) }}</p>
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

        <keel-kube-card class="pending" [heading]="t(keys.pending)" [note]="source.narrowed()">
          @if (podsMissing(); as why) {
            <keel-kube-unavailable [why]="why" />
          }
          @if (page.pending.total) {
            <p class="summary">{{ summary() }}</p>
          }
          @if (page.pending.rows.length) {
            <keel-kube-pending-pods
              [pods]="page.pending.rows"
              [linked]="source.linked()"
              (opened)="source.openObject($event)"
            />
            @if (page.pending.total > page.pending.rows.length) {
              <p class="shown">{{ shownText() }}</p>
            }
          } @else {
            @if (!podsMissing()) {
              <p class="good">{{ source.none(keys.noPending, page.pending.elsewhere) }}</p>
            }
          }
          @if (pendingElsewhere(); as text) {
            <p class="shown elsewhere">{{ text }}</p>
          }
          @if (!podsMissing() && source.can(pendingList)) {
            <button type="button" class="link all-pending" (click)="source.openScreen(pendingList)">
              {{ t(keys.allPending) }}
            </button>
          }
        </keel-kube-card>
      }
    </keel-kube-overview-frame>
  `,
  styleUrls: ['../shared/overview.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeAutoscalingComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly source = new OverviewSource<AutoscalingPage>(AUTOSCALING_OVERVIEW);
  protected readonly keys = AUTOSCALING_KEYS;
  protected readonly pendingList = PENDING_POD_LIST;
  protected readonly rightsScreen = CLUSTER_RIGHTS;

  protected readonly tiles = computed<PhxStatTile[]>(() =>
    (this.source.content()?.counts ?? []).map((count) => ({
      id: count.kind,
      label: this.kindLabel(count.kind),
      value: this.number(count.total),
      notes: this.notes(count),
      href: this.source.screenHref(count.screen),
    })),
  );
  protected readonly lacking = computed(() => {
    const page = this.source.content();
    const named = (parts: readonly string[]) =>
      parts.filter((part) => part !== PODS_PART).map((part) => this.kindLabel(part));
    const denied = named(page?.denied ?? []);
    const unread = named(page?.unread ?? []);
    return { denied, unread, any: denied.length + unread.length > 0 };
  });
  protected readonly elsewhere = computed(() =>
    this.source.others(this.source.content()?.elsewhere),
  );
  protected readonly pendingElsewhere = computed(() =>
    this.source.others(this.source.content()?.pending.elsewhere),
  );
  protected readonly podsMissing = computed<Missing | null>(() => {
    const page = this.source.content();
    if (page?.denied.includes(PODS_PART)) {
      return 'denied';
    }
    return page?.unread.includes(PODS_PART) ? 'unread' : null;
  });
  protected readonly summary = computed(() => {
    const pending = this.source.content()?.pending;
    return this.i18n.t(AUTOSCALING_KEYS.summary, {
      total: this.number(pending?.total ?? 0),
      unscheduled: this.number(pending?.unscheduled ?? 0),
    });
  });
  protected readonly shownText = computed(() => {
    const pending = this.source.content()?.pending;
    return this.i18n.t(OVERVIEW_KEYS.shown, {
      shown: this.number(pending?.rows.length ?? 0),
      total: this.number(pending?.total ?? 0),
    });
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  private number(value: number): string {
    return new Intl.NumberFormat(this.dates.locale()).format(value);
  }

  private kindLabel(kind: string): string {
    const key = `${AUTOSCALING_KEYS.kind}.${kind}`;
    return this.i18n.has(key) ? this.i18n.t(key) : kind;
  }

  private notes(count: AutoscalerCount): PhxStatNote[] {
    return NOTES.filter(([id]) => count[id] > 0).map(([id, tone]) => ({
      id,
      tone,
      text: this.i18n.t(`${AUTOSCALING_KEYS.count}.${id}`, { count: this.number(count[id]) }),
    }));
  }
}
