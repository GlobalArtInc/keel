import { NgTemplateOutlet } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { KubeAboutComponent } from '../shared/about.component';
import { KubeCardComponent } from '../shared/card.component';
import { injectAside } from '../shared/aside';
import { KEYS } from '../workload/workload';
import { factLines, missingPart, sectionsOf, type Linked } from './format';
import { OBJECT_KEYS, type ObjectPage, type Opening } from './object';
import { KubePodEventsComponent } from './pod-events.component';
import { KubeObjectTableComponent } from './table.component';

@Component({
  selector: 'keel-kube-object-overview',
  imports: [
    KubeAboutComponent,
    KubeCardComponent,
    KubeObjectTableComponent,
    KubePodEventsComponent,
    KubeUnavailableComponent,
    NgTemplateOutlet,
    PhxPanelComponent,
  ],
  template: `
    <div class="columns">
      @if (empty()) {
        <div class="column">
          <phx-panel>
            <p class="empty">{{ t(keys.empty) }}</p>
          </phx-panel>
        </div>
      } @else if (beside) {
        <div class="column">
          @if (facts().length) {
            <keel-kube-about [lines]="facts()" [labels]="[]" (opened)="opened.emit($event)" />
          }
          <ng-container *ngTemplateOutlet="cards" />
          @if (page().labels.length) {
            <keel-kube-about [lines]="[]" [labels]="page().labels" />
          }
        </div>
      } @else {
        @if (sections().length || pod()) {
          <div class="column">
            <ng-container *ngTemplateOutlet="cards" />
          </div>
        }
        @if (facts().length || page().labels.length) {
          <keel-kube-about
            class="column"
            [lines]="facts()"
            [labels]="page().labels"
            (opened)="opened.emit($event)"
          />
        }
      }
    </div>

    <ng-template #cards>
      @for (section of sections(); track section.id) {
        <keel-kube-card [attr.data-section]="section.id" [heading]="section.heading">
          @if (section.missing; as why) {
            <keel-kube-unavailable [why]="why" />
          }
          @if (section.rows.length) {
            <keel-kube-object-table
              [columns]="section.columns"
              [rows]="section.rows"
              (opened)="opened.emit($event)"
            />
          }
        </keel-kube-card>
      }
      @if (pod()) {
        <keel-kube-card data-section="events" [heading]="t(eventKeys.events)">
          <keel-kube-pod-events
            [events]="page().events"
            [missing]="eventsMissing()"
            (allOpened)="eventsOpened.emit()"
          />
        </keel-kube-card>
      }
    </ng-template>
  `,
  styles: `
    :host {
      display: block;
      container: kube-object / inline-size;
    }
    .empty {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  styleUrl: '../shared/columns.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectOverviewComponent {
  readonly page = input.required<ObjectPage>();
  readonly screens = input.required<ReadonlySet<string>>();

  readonly opened = output<Opening>();
  readonly eventsOpened = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly beside = injectAside() !== null;
  protected readonly keys = OBJECT_KEYS;
  protected readonly eventKeys = KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);
  private readonly can: Linked = (screen) => this.screens().has(screen);

  protected readonly sections = computed(() =>
    sectionsOf(this.page(), this.can, this.dates, this.translate),
  );
  protected readonly facts = computed(() => factLines(this.page(), this.can, this.translate));
  protected readonly pod = computed(() => this.page().kind === 'Pod');
  protected readonly eventsMissing = computed(() => missingPart(this.page(), 'events'));
  protected readonly empty = computed(
    () =>
      !this.sections().length && !this.pod() && !this.facts().length && !this.page().labels.length,
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
