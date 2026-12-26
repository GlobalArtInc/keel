import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { OVERVIEW_KEYS } from './overview';

@Component({
  selector: 'keel-kube-lacking',
  template: `
    @for (line of lines(); track line.why) {
      <p [attr.data-why]="line.why">{{ line.text }}</p>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    p {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeLackingComponent {
  readonly denied = input.required<readonly string[]>();
  readonly unread = input.required<readonly string[]>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly lines = computed(() => {
    const list = new Intl.ListFormat(this.dates.locale(), { type: 'conjunction' });
    return [
      { why: 'denied', key: OVERVIEW_KEYS.deniedNamed, parts: this.denied() },
      { why: 'unread', key: OVERVIEW_KEYS.unreadNamed, parts: this.unread() },
    ]
      .filter((line) => line.parts.length > 0)
      .map((line) => ({
        why: line.why,
        text: this.i18n.t(line.key, { parts: list.format(line.parts) }),
      }));
  });
}
