import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  Injector,
  afterNextRender,
  inject,
  input,
  signal,
} from '@angular/core';
import { ReactiveFormsModule } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import {
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxIconButtonComponent,
  PhxInputComponent,
  PhxPanelComponent,
} from '@globalart/phoenix-ui';
import type { FileRow, StackForm, VariableRow } from './form';
import { goToLineOfField } from './goto';
import { KEYS, type Service, type StackDetail } from './stack';

const MOUNTED: readonly string[] = ['file', 'configs', 'secrets'];

@Component({
  selector: 'keel-containers-stack-inputs',
  imports: [
    ReactiveFormsModule,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxIconButtonComponent,
    PhxInputComponent,
    PhxPanelComponent,
  ],
  template: `
    <phx-panel [title]="t(keys.inputsTitle)">
      @if (form().variables().length) {
        <div class="variables">
          @if (!editing()) {
            <table>
              <thead>
                <tr>
                  <th scope="col">{{ t(keys.variable) }}</th>
                  <th scope="col" class="end">{{ t(keys.value) }}</th>
                </tr>
              </thead>
              <tbody>
                @for (row of form().variables(); track row.rid) {
                  <tr>
                    <td>{{ row.name.value }}</td>
                    <td class="end">{{ shownValue(row) }}</td>
                  </tr>
                }
              </tbody>
            </table>
          } @else {
            @for (row of form().variables(); track row.rid) {
              <div class="row" [attr.data-row]="row.rid">
                <phx-input
                  class="name"
                  [formControl]="row.name"
                  [label]="t(keys.variable)"
                  autocomplete="off"
                  [error]="errorOf('variables', row.rid, 'name')"
                  width="full"
                />
                <phx-input
                  class="value"
                  [type]="row.secret() ? 'password' : 'text'"
                  [formControl]="row.value"
                  [label]="t(keys.value)"
                  [placeholder]="kept('variables', row) ? t(keys.keep) : null"
                  [autocomplete]="row.secret() ? 'new-password' : 'off'"
                  [error]="errorOf('variables', row.rid, 'value') ?? revealOf('variables', row)"
                  width="full"
                />
                <phx-checkbox
                  class="secret"
                  [label]="t(keys.secret)"
                  [checked]="row.secret()"
                  (checkedChange)="form().setSecret(row, $event)"
                />
                <button
                  phxIconButton="transparent"
                  type="button"
                  class="remove"
                  icon="trash-2"
                  [label]="t(keys.removeVariable, { name: row.name.value })"
                  [title]="t(keys.removeVariable, { name: row.name.value })"
                  (click)="form().removeVariable(row)"
                ></button>
              </div>
            }
          }
        </div>
      }

      @if (form().files().length) {
        <div class="files">
          <table>
            <thead>
              <tr>
                <th scope="col">{{ t(keys.file) }}</th>
                <th scope="col" class="end">{{ t(keys.usedBy) }}</th>
              </tr>
            </thead>
            <tbody>
              @for (row of form().files(); track row.rid) {
                <tr>
                  <td>
                    <button
                      type="button"
                      class="link file-name"
                      [attr.aria-expanded]="opened() === row.rid"
                      (click)="toggle(row)"
                    >
                      {{ row.name.value || t(keys.file) }}
                    </button>
                  </td>
                  <td class="end">{{ usedBy(row) }}</td>
                </tr>
              }
            </tbody>
          </table>
          @for (row of form().files(); track row.rid) {
            @if (opened() === row.rid) {
              <div class="editor" [attr.data-row]="row.rid">
                <phx-input
                  class="name"
                  [formControl]="row.name"
                  [label]="t(keys.file)"
                  autocomplete="off"
                  [error]="errorOf('files', row.rid, 'name')"
                  width="full"
                />
                <phx-input
                  class="content"
                  multiline
                  [rows]="6"
                  [formControl]="row.content"
                  [label]="t(keys.content)"
                  [placeholder]="kept('files', row) ? t(keys.keep) : null"
                  [autocomplete]="row.secret() ? 'new-password' : 'off'"
                  [error]="errorOf('files', row.rid, 'content') ?? revealOf('files', row)"
                  width="full"
                />
                <phx-checkbox
                  class="secret"
                  [label]="t(keys.secret)"
                  [checked]="row.secret()"
                  (checkedChange)="form().setSecret(row, $event)"
                />
                <button
                  phxIconButton="transparent"
                  type="button"
                  class="remove"
                  icon="trash-2"
                  [label]="t(keys.removeFile, { name: row.name.value })"
                  [title]="t(keys.removeFile, { name: row.name.value })"
                  (click)="form().removeFile(row)"
                ></button>
              </div>
            }
          }
        </div>
      }

      <p class="hint">{{ t(keys.inputsHint) }}</p>
      @if (missingVariables().length || missingFiles().length) {
        <div class="missing">
          @for (name of missingVariables(); track name) {
            <button phxButton type="button" class="add-missing" (click)="addVariable(name)">
              {{ t(keys.addNamed, { name }) }}
            </button>
          }
          @for (name of missingFiles(); track name) {
            <button phxButton type="button" class="add-missing" (click)="addFile(name)">
              {{ t(keys.addNamed, { name }) }}
            </button>
          }
        </div>
      }
      <div class="links">
        @if (form().variables().length) {
          <button type="button" class="link edit-variables" (click)="editing.set(!editing())">
            {{ t(editing() ? keys.done : keys.editVariables) }}
          </button>
        }
        <button type="button" class="link add-variable" (click)="addVariable('')">
          {{ t(keys.addVariable) }}
        </button>
        <button type="button" class="link add-file" (click)="addFile('')">
          {{ t(keys.addFile) }}
        </button>
      </div>
    </phx-panel>
  `,
  styles: `
    :host {
      display: block;
    }
    table {
      width: 100%;
      border-collapse: collapse;
      font: var(--phx-text-14);
    }
    th {
      font-weight: 400;
      color: var(--phx-ink-muted);
      text-align: left;
    }
    th,
    td {
      padding: 6px 0;
      overflow-wrap: anywhere;
    }
    .end {
      padding-left: 8px;
      text-align: right;
    }
    .row {
      display: grid;
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.5fr) auto auto;
      gap: 8px;
      align-items: end;
      margin-bottom: 8px;
    }
    .editor {
      display: grid;
      gap: 8px;
      justify-items: start;
      margin-top: 8px;
    }
    .editor phx-input {
      justify-self: stretch;
    }
    .files {
      margin-top: 12px;
    }
    .hint {
      margin: 12px 0 8px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .missing,
    .links {
      display: flex;
      flex-wrap: wrap;
      gap: 8px 16px;
    }
    .missing {
      margin-bottom: 8px;
    }
    .link {
      padding: 0;
      font: var(--phx-text-14);
      color: var(--phx-accent);
      cursor: pointer;
      background: none;
      border: 0;
    }
    @media (max-width: 640px) {
      .row {
        grid-template-columns: minmax(0, 1fr);
        justify-items: start;
      }
      .row phx-input {
        justify-self: stretch;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class StackInputsComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly injector = inject(Injector);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);

  readonly form = input.required<StackForm>();
  readonly saved = input.required<StackDetail | null>();
  readonly services = input.required<readonly Service[]>();
  readonly missingVariables = input.required<readonly string[]>();
  readonly missingFiles = input.required<readonly string[]>();
  readonly errors = input.required<ReadonlyMap<string, string>>();

  protected readonly keys = KEYS;
  protected readonly editing = signal(false);
  protected readonly opened = signal<number | null>(null);

  reveal(name: string, line: number): void {
    const row = this.form()
      .files()
      .find((held) => held.name.value.trim() === name);
    if (row === undefined) {
      return;
    }
    this.opened.set(row.rid);
    afterNextRender(
      () => {
        const field = this.element.nativeElement.querySelector<HTMLTextAreaElement>(
          `[data-row="${row.rid}"] .content textarea`,
        );
        if (field !== null) {
          goToLineOfField(field, line);
        }
      },
      { injector: this.injector },
    );
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected shownValue(row: VariableRow): string {
    if (row.secret()) {
      return this.t(KEYS.hidden);
    }
    return row.value.value === '' ? this.t(KEYS.missing) : row.value.value;
  }

  protected kept(list: 'variables' | 'files', row: VariableRow | FileRow): boolean {
    return row.secret() && this.stored(list, row)?.secret === true;
  }

  protected revealOf(list: 'variables' | 'files', row: VariableRow | FileRow): string | null {
    const typed = 'value' in row ? row.value.value : row.content.value;
    return !row.secret() && this.stored(list, row)?.secret === true && typed === ''
      ? this.t(KEYS.reveal)
      : null;
  }

  protected errorOf(list: string, rid: number, part: string): string | null {
    return this.errors().get(`${list}:${rid}:${part}`) ?? null;
  }

  protected usedBy(row: FileRow): string {
    const name = row.name.value;
    return this.services()
      .flatMap((service) =>
        service.volumes
          .filter((mount) => MOUNTED.includes(mount.kind) && mount.source === name)
          .map((mount) =>
            mount.readOnly ? this.t(KEYS.readOnly, { name: service.container }) : service.container,
          ),
      )
      .join(', ');
  }

  protected toggle(row: FileRow): void {
    this.opened.update((held) => (held === row.rid ? null : row.rid));
  }

  protected addVariable(name: string): void {
    const row = this.form().addVariable(name);
    this.editing.set(true);
    this.focus(row.rid, name === '' ? '.name input' : '.value input');
  }

  protected addFile(name: string): void {
    const row = this.form().addFile(name);
    this.opened.set(row.rid);
    this.focus(row.rid, name === '' ? '.name input' : '.content textarea');
  }

  private stored(list: 'variables' | 'files', row: VariableRow | FileRow) {
    return this.saved()?.[list].find((held) => held.name === row.name.value.trim());
  }

  private focus(rid: number, field: string): void {
    afterNextRender(
      () =>
        this.element.nativeElement
          .querySelector<HTMLElement>(`[data-row="${rid}"] ${field}`)
          ?.focus(),
      { injector: this.injector },
    );
  }
}
