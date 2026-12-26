import { ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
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
      @if (notice().open; as link) {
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

  private readonly navigation = inject(KeelNavigation);

  protected open(link: NoticeLink): void {
    void this.navigation.screen({ screen: link.screen, params: link.params ?? {} });
  }
}
