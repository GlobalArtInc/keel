import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxIconComponent, PhxPanelComponent } from '@globalart/phoenix-ui';
import { KEYS, changeItems, type Checked } from './stack';

@Component({
  selector: 'keel-containers-stack-changes',
  imports: [PhxIconComponent, PhxPanelComponent],
  template: `
    <phx-panel [title]="t(keys.changesTitle)">
      @if (waiting(); as message) {
        <p class="quiet">{{ t(message) }}</p>
      } @else {
        @if (checked()?.changesUnknown) {
          <p class="quiet unknown">{{ t(keys.changesUnknown) }}</p>
        }
        @if (items().length === 0) {
          <p class="quiet">{{ t(keys.changesNone) }}</p>
        } @else {
          <ul>
            @for (item of items(); track $index) {
              <li>
                <phx-icon [name]="item.icon" [size]="16" [attr.data-tone]="item.tone" />
                <div>
                  <span class="title">{{ item.title }}</span>
                  @if (item.text) {
                    <span class="quiet text">{{ item.text }}</span>
                  }
                </div>
              </li>
            }
          </ul>
        }
        @if (fallback()) {
          <p class="quiet fallback">{{ t(keys.changesFallback) }}</p>
        }
      }
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
    }
    p {
      margin: 0;
      font: var(--phx-text-14);
    }
    .quiet {
      color: var(--phx-ink-muted);
    }
    ul {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    li {
      display: flex;
      gap: 12px;
      padding: 8px 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    li + li {
      border-top: 1px solid var(--phx-border);
    }
    li span {
      display: block;
    }
    phx-icon[data-tone='warning'] {
      color: var(--phx-warning);
    }
    .unknown,
    .fallback {
      margin-top: 8px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class StackChangesComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  readonly checked = input.required<Checked | null>();

  protected readonly keys = KEYS;

  protected readonly waiting = computed(() => {
    const checked = this.checked();
    if (checked === null) {
      return KEYS.changesPending;
    }
    if (checked.refusals.length > 0) {
      return KEYS.changesRefused;
    }
    if (checked.changes === null) {
      return checked.blocked.length > 0 ? KEYS.changesBlocked : KEYS.changesPending;
    }
    return null;
  });
  protected readonly items = computed(() => {
    const checked = this.checked();
    return checked === null
      ? []
      : changeItems(checked, (key, params) => this.i18n.t(key, params), this.dates.locale());
  });
  protected readonly fallback = computed(
    () =>
      this.checked()?.changes?.some(
        (change) =>
          change.thing === 'container' &&
          (change.action === 'create' || change.action === 'recreate'),
      ) ?? false,
  );

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }
}
