import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent, PhxCheckboxComponent } from '@globalart/phoenix-ui';
import type { Opening } from '../object/object';
import { KubeCardComponent } from '../shared/card.component';
import { moment } from '../shared/time';
import { CREATE_KEYS, isCreatable, needsConsent, objectItem, type ObjectsMade } from './create';

@Component({
  selector: 'keel-kube-create-objects',
  imports: [KubeCardComponent, PhxButtonComponent, PhxCheckboxComponent],
  template: `
    <keel-kube-card [heading]="t(keys.objects)" [count]="checkedAt()">
      <ul class="objects" [attr.aria-label]="t(keys.objects)">
        @for (item of items(); track $index) {
          <li class="object" [attr.data-line]="item.line">
            <div class="top">
              <span class="name">{{ item.title }}</span>
              <span class="state" [attr.data-tone]="item.tone">{{ item.status }}</span>
            </div>
            <p class="where">{{ item.place }}</p>
            @if (item.notes.length) {
              <ul class="notes">
                @for (note of item.notes; track $index) {
                  <li [attr.data-tone]="note.tone" [class.loud]="note.loud">
                    @if (note.path) {
                      <code>{{ note.path }}</code>
                    }
                    @if (note.open; as target) {
                      <button type="button" class="link open-it" (click)="opened.emit(target)">
                        {{ t(keys.openIt) }}
                      </button>
                      &ngsp;
                    }
                    <span class="said">{{ note.text }}</span>
                  </li>
                }
              </ul>
            }
          </li>
        }
      </ul>
      @if (creatable()) {
        <div class="foot">
          @if (consent()) {
            <phx-checkbox
              class="agree"
              [label]="t(keys.consent)"
              [checked]="agreed()"
              [disabled]="creating()"
              (checkedChange)="agreedChange.emit($event)"
            />
          }
          <div>
            <button
              phxButton="primary"
              type="button"
              icon="plus"
              class="create"
              [loading]="creating()"
              [disabled]="consent() && !agreed()"
              (click)="confirmed.emit()"
            >
              {{ label() }}
            </button>
          </div>
          @if (made().objects.length > 1) {
            <p class="order">{{ t(keys.order) }}</p>
          }
        </div>
      }
    </keel-kube-card>
  `,
  styleUrl: '../shared/table.css',
  styles: `
    keel-kube-card {
      align-self: stretch;
    }
    ul {
      padding: 0;
      margin: 0;
      list-style: none;
    }
    p {
      margin: 0;
    }
    .objects,
    .foot {
      align-self: stretch;
      min-width: 0;
    }
    .object {
      padding: 11px 0;
      border-top: 1px solid var(--phx-line);
    }
    .object:first-child {
      padding-top: 0;
      border-top: 0;
    }
    .top {
      display: flex;
      gap: 10px;
      align-items: baseline;
    }
    .name {
      flex: 1;
      min-width: 0;
      font-weight: 500;
      overflow-wrap: anywhere;
    }
    .state {
      white-space: nowrap;
    }
    .where,
    .order,
    .said {
      color: var(--phx-ink-muted);
    }
    .notes {
      display: grid;
      gap: 7px;
      margin-top: 7px;
    }
    .notes li {
      padding-left: 11px;
      border-left: 2px solid var(--phx-line-strong);
      overflow-wrap: anywhere;
    }
    .notes li[data-tone='danger'] {
      border-color: var(--phx-danger);
    }
    .notes li[data-tone='warning'] {
      border-color: var(--phx-warning);
    }
    .notes li.loud .said {
      color: var(--phx-ink);
    }
    code {
      display: block;
      font: var(--phx-mono-14);
    }
    .foot {
      display: flex;
      flex-direction: column;
      gap: 12px;
      padding-top: 14px;
      border-top: 1px solid var(--phx-line);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCreateObjectsComponent {
  readonly made = input.required<ObjectsMade>();
  readonly agreed = input.required<boolean>();
  readonly creating = input.required<boolean>();

  readonly agreedChange = output<boolean>();
  readonly confirmed = output<void>();
  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = CREATE_KEYS;

  protected readonly items = computed(() =>
    this.made().objects.map((object) =>
      objectItem(object, (key, params) => this.i18n.t(key, params)),
    ),
  );
  protected readonly checkedAt = computed(() =>
    this.i18n.t(CREATE_KEYS.checkedAt, { time: moment(this.made().checkedAt, this.dates) }),
  );
  protected readonly creatable = computed(() => isCreatable(this.made()));
  protected readonly consent = computed(() => needsConsent(this.made()));
  protected readonly label = computed(() => {
    const count = this.made().objects.length;
    return count === 1
      ? this.i18n.t(CREATE_KEYS.createOne)
      : this.i18n.t(CREATE_KEYS.create, { count });
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}
