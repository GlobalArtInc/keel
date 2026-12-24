import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { KeelFieldComponent } from './field.component';
import type { FormPage } from './model';
import { KeelNoteComponent } from './note.component';

@Component({
  selector: 'keel-page',
  imports: [KeelFieldComponent, KeelNoteComponent],
  template: `
    @if (page().note; as first) {
      @if (first.visible()) {
        <keel-note [note]="first.note" />
      }
    }
    @for (field of page().fields; track field.name) {
      @if (field.visible()) {
        <keel-field [field]="field" />
      }
    }
    @for (later of page().notesAfter; track $index) {
      @if (later.visible()) {
        <keel-note [note]="later.note" />
      }
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: var(--phx-form-row-gap, 28px);
      min-width: 0;
      container: keel-form / inline-size;
    }
  `,
  host: {
    '[attr.data-page]': 'page().id',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelPageComponent {
  readonly page = input.required<FormPage>();
}
