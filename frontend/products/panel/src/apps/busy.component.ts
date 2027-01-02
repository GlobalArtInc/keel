import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n, type TaskDetail } from '@globalart/keel/client';
import { PhxBannerComponent, PhxProgressBarComponent } from '@globalart/phoenix-ui';
import { KEYS } from './apps';

export interface BusyLine {
  text: string | null;
  done: number;
  total: number | null;
}

@Component({
  selector: 'panel-apps-busy',
  imports: [PhxBannerComponent, PhxProgressBarComponent],
  template: `
    <phx-banner status="info" [title]="title()">
      {{ text() }}
      @if (line(); as line) {
        @if (line.text; as message) {
          <p class="task">{{ message }}</p>
        }
        <phx-progress-bar
          [value]="line.done"
          [max]="line.total ?? 100"
          [indeterminate]="line.total === null"
          [label]="title()"
        />
      }
    </phx-banner>
  `,
  styles: `
    :host,
    phx-banner,
    phx-progress-bar {
      display: block;
    }
    .task {
      margin: 8px 0 6px;
    }
    phx-progress-bar {
      margin-top: 8px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppsBusyComponent {
  private readonly i18n = inject(KeelI18n);

  readonly task = input<TaskDetail | null>(null);

  protected readonly title = computed(() => this.i18n.t(KEYS.gateBusy));
  protected readonly text = computed(() => this.i18n.t(KEYS.gateBusyText));

  protected readonly line = computed<BusyLine | null>(() => {
    const task = this.task();
    if (task === null) {
      return null;
    }
    const message = task.message ?? null;
    const total = task.total ?? null;
    return {
      text: message === null || !this.i18n.has(message) ? message : this.i18n.t(message),
      done: task.done,
      total: total === 0 ? null : total,
    };
  });
}
