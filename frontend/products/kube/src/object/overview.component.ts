import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxPanelComponent } from '@globalart/phoenix-ui';
import { KubeUnavailableComponent } from '../cluster/unavailable.component';
import { KubeCardComponent } from '../shared/card.component';
import { factLines, sectionsOf, type Linked } from './format';
import { OBJECT_KEYS, type ObjectPage, type Opening } from './object';
import { KubeObjectTableComponent } from './table.component';

@Component({
  selector: 'keel-kube-object-overview',
  imports: [
    KubeCardComponent,
    KubeObjectTableComponent,
    KubeUnavailableComponent,
    PhxPanelComponent,
  ],
  template: `
    <div class="columns">
      @if (sections().length) {
        <div class="column">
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
        </div>
      }
      @if (facts().length || page().labels.length) {
        <div class="column">
          @if (facts().length) {
            <keel-kube-card data-section="facts" [heading]="t(keys.about)">
              <dl class="facts">
                @for (line of facts(); track line.id) {
                  <dt>{{ line.label }}</dt>
                  <dd [attr.data-row]="line.id">
                    @if (line.open; as open) {
                      <button type="button" class="link" (click)="opened.emit(open)">
                        {{ line.text }}
                      </button>
                    } @else {
                      <span [class.mono]="line.mono">{{ line.text }}</span>
                    }
                    @if (line.missing; as why) {
                      <keel-kube-unavailable [why]="why" />
                    }
                  </dd>
                }
              </dl>
            </keel-kube-card>
          }
          @if (page().labels.length) {
            <keel-kube-card data-section="labels" [heading]="t(keys.labels)">
              <dl class="facts">
                @for (label of page().labels; track $index) {
                  <dt>{{ label.name }}</dt>
                  <dd>{{ label.value }}</dd>
                }
              </dl>
            </keel-kube-card>
          }
        </div>
      }
      @if (!sections().length && !facts().length && !page().labels.length) {
        <div class="column">
          <phx-panel>
            <p class="empty">{{ t(keys.empty) }}</p>
          </phx-panel>
        </div>
      }
    </div>
  `,
  styles: `
    :host {
      display: block;
      container: kube-object / inline-size;
    }
    .facts {
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .link {
      align-self: flex-start;
      padding: 0;
      font: inherit;
      color: var(--phx-accent-text);
      text-align: left;
      overflow-wrap: anywhere;
      cursor: pointer;
      background: none;
      border: 0;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .mono {
      font-family: var(--phx-font-mono);
    }
    .empty {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  styleUrls: ['../shared/columns.css', '../shared/facts.css'],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeObjectOverviewComponent {
  readonly page = input.required<ObjectPage>();
  readonly screens = input.required<ReadonlySet<string>>();

  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = OBJECT_KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);
  private readonly can: Linked = (screen) => this.screens().has(screen);

  protected readonly sections = computed(() =>
    sectionsOf(this.page(), this.can, this.dates, this.translate),
  );
  protected readonly facts = computed(() => factLines(this.page(), this.can, this.translate));

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
