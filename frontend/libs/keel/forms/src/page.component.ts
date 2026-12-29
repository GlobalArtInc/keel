import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';
import { KeelFieldComponent } from './field.component';
import type { FormField, FormPage } from './model';
import { KeelNoteBodyComponent } from './note-body.component';
import { KeelNoteComponent } from './note.component';

@Component({
  selector: 'keel-page',
  imports: [KeelFieldComponent, KeelNoteBodyComponent, KeelNoteComponent],
  template: `
    @if (page().note; as first) {
      @if (first.visible()) {
        <keel-note [note]="first.note" />
      }
    }
    @for (notice of page().notices(); track $index) {
      <keel-note-body
        role="status"
        [attr.data-tone]="notice.tone"
        [tone]="notice.tone"
        [heading]="notice.title"
        [text]="notice.text ?? null"
        [command]="notice.command ?? null"
      />
    }
    @for (row of rows(); track row.field.name) {
      @if (shown(row)) {
        <keel-field [field]="row.field" [beside]="row.beside" [alone]="rows().length === 1" />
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

  protected readonly rows = computed(() => rowsOf(this.page().fields));

  protected shown(row: FieldRow): boolean {
    return row.field.visible() || row.beside.some((field) => field.visible());
  }
}

interface FieldRow {
  field: FormField;
  beside: FormField[];
}

function rowsOf(fields: readonly FormField[]): FieldRow[] {
  const rows = new Map<string, FieldRow>();
  for (const field of fields) {
    const host = field.ui.beside ? rows.get(field.ui.beside) : undefined;
    if (host === undefined) {
      rows.set(field.name, { field, beside: [] });
    } else {
      host.beside.push(field);
    }
  }
  return [...rows.values()];
}
