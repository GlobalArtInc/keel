import { NgTemplateOutlet } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import { KEYS as CONNECT_KEYS } from '../cluster-connect/connect';
import { KubeCommandComponent } from '../cluster-connect/command.component';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { KubeAboutComponent } from '../shared/about.component';
import { KubeCardComponent } from '../shared/card.component';
import { injectAside } from '../shared/aside';
import { KEYS } from '../workload/workload';
import { factLines, missingPart, sectionsOf, type Linked } from './format';
import { forwardCommand } from './forward';
import { OBJECT_KEYS, PODS_READY_FACT, type ObjectPage, type Opening } from './object';
import { EVENTS_SHOWN, KubePodEventsComponent } from './pod-events.component';
import { KubeObjectTableComponent } from './table.component';

interface ForwardPlace {
  section: string;
  note: string;
}

const POD_FORWARD: ForwardPlace = { section: 'containers', note: OBJECT_KEYS.forwardPodNote };
const SERVICE_FORWARD: ForwardPlace = { section: 'ports', note: OBJECT_KEYS.forwardNote };
const EVENTFUL_KINDS: readonly string[] = ['Pod', 'Service'];

@Component({
  selector: 'keel-kube-object-overview',
  imports: [
    KubeAboutComponent,
    KubeCardComponent,
    KubeCommandComponent,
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
            <keel-kube-about
              [lines]="facts()"
              [labels]="[]"
              [titled]="false"
              (opened)="opened.emit($event)"
            />
          }
          <ng-container *ngTemplateOutlet="cards; context: { list: leading() }" />
          <ng-container *ngTemplateOutlet="happened" />
          <ng-container *ngTemplateOutlet="cards; context: { list: trailing() }" />
          @if (page().labels.length) {
            <keel-kube-about [lines]="[]" [labels]="page().labels" />
          }
        </div>
      } @else {
        @if (sections().length || eventful()) {
          <div class="column">
            <ng-container *ngTemplateOutlet="cards; context: { list: sections() }" />
            <ng-container *ngTemplateOutlet="happened" />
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

    <ng-template #cards let-list="list">
      @for (section of list; track section.id) {
        <keel-kube-card
          [attr.data-section]="section.id"
          [heading]="section.heading"
          [count]="section.count"
        >
          @if (section.missing; as why) {
            <keel-kube-unavailable [why]="why" />
          }
          @if (section.empty; as text) {
            <p class="none">{{ text }}</p>
          }
          @if (section.rows.length) {
            <keel-kube-object-table
              [columns]="section.columns"
              [rows]="section.rows"
              [details]="section.details"
              (opened)="opened.emit($event)"
            />
          }
          @if (section.id === forwardPlace().section && forward(); as command) {
            <div class="forward">
              <p class="forward-title">{{ t(keys.forward) }}</p>
              <keel-kube-command
                [text]="command"
                [label]="t(keys.forward)"
                [copyLabel]="t(connect.copyCommand)"
              />
              <p class="forward-note">{{ t(forwardPlace().note) }}</p>
            </div>
          }
        </keel-kube-card>
      }
    </ng-template>

    <ng-template #happened>
      @if (eventful()) {
        <keel-kube-card data-section="events" [heading]="t(eventKeys.events)">
          @if (allEvents(); as all) {
            <button
              phxPanelActions
              type="button"
              class="more"
              [attr.aria-label]="all.label"
              (click)="eventsOpened.emit()"
            >
              {{ all.text }}
            </button>
          }
          <keel-kube-pod-events
            [events]="page().events"
            [total]="page().eventsTotal"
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
    .empty,
    .none {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .forward {
      display: flex;
      flex-direction: column;
      gap: 8px;
      align-self: stretch;
      min-width: 0;
    }
    .forward-title {
      margin: 0;
      font: var(--phx-heading-14);
      color: var(--phx-ink);
    }
    .forward-note {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .more {
      padding: 0;
      font: var(--phx-text-14);
      color: var(--phx-accent-text);
      cursor: pointer;
      background: none;
      border: 0;
    }
    .more:focus-visible {
      outline: var(--phx-focus-ring);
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
  protected readonly connect = CONNECT_KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);
  private readonly can: Linked = (screen) => this.screens().has(screen);

  protected readonly sections = computed(() =>
    sectionsOf(this.page(), this.can, this.dates, this.translate),
  );
  protected readonly leading = computed(() =>
    this.sections().filter((section) => section.id !== 'conditions'),
  );
  protected readonly trailing = computed(() =>
    this.sections().filter((section) => section.id === 'conditions'),
  );
  protected readonly facts = computed(() => {
    const lines = factLines(this.page(), this.can, this.translate);
    return this.beside && this.sections().some((section) => section.id === 'pods')
      ? lines.filter((line) => line.id !== PODS_READY_FACT)
      : lines;
  });
  protected readonly eventful = computed(() => EVENTFUL_KINDS.includes(this.page().kind));
  protected readonly allEvents = computed(() => {
    const count = this.page().eventsTotal;
    return this.beside && count > EVENTS_SHOWN
      ? {
          text: this.i18n.t(OBJECT_KEYS.allEvents, { count }),
          label: this.i18n.t(OBJECT_KEYS.allEventsLabel, { count }),
        }
      : null;
  });
  protected readonly eventsMissing = computed(() => missingPart(this.page(), 'events'));
  protected readonly forward = computed(() => forwardCommand(this.page()));
  protected readonly forwardPlace = computed(() =>
    this.page().kind === 'Pod' ? POD_FORWARD : SERVICE_FORWARD,
  );
  protected readonly empty = computed(
    () =>
      !this.sections().length &&
      !this.eventful() &&
      !this.facts().length &&
      !this.page().labels.length,
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
