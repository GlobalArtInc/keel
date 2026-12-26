import { computed, signal, type WritableSignal } from '@angular/core';
import { FormControl } from '@angular/forms';
import { draftOf, looksSecret, type Draft, type StackDetail } from './stack';

export interface VariableRow {
  rid: number;
  name: FormControl<string>;
  value: FormControl<string>;
  secret: WritableSignal<boolean>;
}

export interface FileRow {
  rid: number;
  name: FormControl<string>;
  content: FormControl<string>;
  secret: WritableSignal<boolean>;
}

function control(value: string): FormControl<string> {
  return new FormControl(value, { nonNullable: true });
}

export class StackForm {
  readonly server = control('');
  readonly name = control('');
  readonly file = control('');

  private readonly heldVariables = signal<VariableRow[]>([]);
  private readonly heldFiles = signal<FileRow[]>([]);
  private readonly revision = signal(0);
  private lastRow = 0;

  readonly variables = this.heldVariables.asReadonly();
  readonly files = this.heldFiles.asReadonly();
  readonly version = this.revision.asReadonly();

  readonly draft = computed<Draft>(() => {
    this.revision();
    return {
      server: this.server.value,
      name: this.name.value,
      file: this.file.value,
      variables: this.variables().map((row) => ({
        name: row.name.value,
        value: row.value.value,
        secret: row.secret(),
      })),
      files: this.files().map((row) => ({
        name: row.name.value,
        content: row.content.value,
        secret: row.secret(),
      })),
    };
  });

  constructor(private readonly edited: () => void) {
    for (const held of [this.server, this.name, this.file]) {
      this.watch(held);
    }
  }

  adopt(saved: StackDetail): void {
    const draft = draftOf(saved);
    this.server.setValue(draft.server, { emitEvent: false });
    this.name.setValue(draft.name, { emitEvent: false });
    this.file.setValue(draft.file, { emitEvent: false });
    this.heldVariables.set(
      draft.variables.map((row) => this.variableRow(row.name, row.value, row.secret)),
    );
    this.heldFiles.set(draft.files.map((row) => this.fileRow(row.name, row.content, row.secret)));
    this.revision.update((held) => held + 1);
  }

  addVariable(name: string): VariableRow {
    const row = this.variableRow(name, '', looksSecret(name));
    this.heldVariables.update((rows) => [...rows, row]);
    this.touch();
    return row;
  }

  addFile(name: string): FileRow {
    const row = this.fileRow(name, '', false);
    this.heldFiles.update((rows) => [...rows, row]);
    this.touch();
    return row;
  }

  removeVariable(row: VariableRow): void {
    this.heldVariables.update((rows) => rows.filter((held) => held !== row));
    this.touch();
  }

  removeFile(row: FileRow): void {
    this.heldFiles.update((rows) => rows.filter((held) => held !== row));
    this.touch();
  }

  setSecret(row: VariableRow | FileRow, secret: boolean): void {
    row.secret.set(secret);
    this.touch();
  }

  wipe(): void {
    for (const row of this.variables()) {
      if (row.secret()) {
        row.value.setValue('', { emitEvent: false });
      }
    }
    for (const row of this.files()) {
      if (row.secret()) {
        row.content.setValue('', { emitEvent: false });
      }
    }
    this.revision.update((held) => held + 1);
  }

  private touch(): void {
    this.revision.update((held) => held + 1);
    this.edited();
  }

  private watch(held: FormControl<string>): void {
    held.valueChanges.subscribe(() => this.touch());
  }

  private variableRow(name: string, value: string, secret: boolean): VariableRow {
    const row = {
      rid: ++this.lastRow,
      name: control(name),
      value: control(value),
      secret: signal(secret),
    };
    this.watch(row.name);
    this.watch(row.value);
    return row;
  }

  private fileRow(name: string, content: string, secret: boolean): FileRow {
    const row = {
      rid: ++this.lastRow,
      name: control(name),
      content: control(content),
      secret: signal(secret),
    };
    this.watch(row.name);
    this.watch(row.content);
    return row;
  }
}
