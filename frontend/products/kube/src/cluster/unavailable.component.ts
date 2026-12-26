import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KEYS, type Missing } from './cluster';

const TEXTS: Readonly<Record<Missing, string>> = {
  denied: KEYS.denied,
  unread: KEYS.unread,
  silent: KEYS.silentPart,
};

@Component({
  selector: 'keel-kube-unavailable',
  template: `
    <p class="why" [attr.data-why]="why()">{{ text() }}</p>
    @if (why() === 'denied' && access()) {
      <button type="button" class="link change-access" (click)="opened.emit()">
        {{ changeLabel() }}
      </button>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 8px;
    }
    p {
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeUnavailableComponent {
  readonly why = input.required<Missing>();
  readonly access = input(false);

  readonly opened = output<void>();

  private readonly i18n = inject(KeelI18n);

  protected readonly text = computed(() => this.i18n.t(TEXTS[this.why()]));
  protected readonly changeLabel = computed(() => this.i18n.t(KEYS.changeAccess));
}
