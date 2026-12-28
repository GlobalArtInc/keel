import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelNoteBodyComponent } from '@globalart/keel/forms';
import type { Notice, NoticeLink } from '@globalart/keel/meta';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import { KeelNavigation } from '../navigation';

@Component({
  selector: 'keel-list-notice',
  imports: [KeelNoteBodyComponent, PhxButtonComponent],
  template: `
    <keel-note-body
      [tone]="notice().tone"
      [heading]="notice().title"
      [text]="notice().text ?? null"
      [command]="notice().command ?? null"
    >
      @if (link(); as link) {
        <button phxButton type="button" data-notice-open (click)="open(link)">
          {{ link.label }}
        </button>
      }
    </keel-note-body>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
  `,
  host: { role: 'status', '[attr.data-tone]': 'notice().tone' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelListNoticeComponent {
  readonly notice = input.required<Notice>();
  readonly actions = input<readonly string[]>([]);
  readonly act = output<string>();

  private readonly navigation = inject(KeelNavigation);

  protected readonly link = computed(() => {
    const link = this.notice().open ?? null;
    const action = link?.action ?? null;
    return action === null || this.actions().includes(action) ? link : null;
  });

  protected open(link: NoticeLink): void {
    if (link.action) {
      this.act.emit(link.action);
      return;
    }
    void this.navigation.screen({ screen: link.screen, params: link.params ?? {} });
  }
}
