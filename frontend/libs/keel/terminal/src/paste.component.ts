import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PHX_LABELS,
  PHX_MODAL_DATA,
  PhxButtonComponent,
  PhxFormButtonsComponent,
  PhxModalRef,
} from '@globalart/phoenix-ui';
import { pasteLines } from './guard';

@Component({
  selector: 'keel-terminal-paste',
  imports: [PhxButtonComponent, PhxFormButtonsComponent],
  template: `
    <p class="text">{{ text }}</p>
    <div class="scroll" role="region" tabindex="0" [attr.aria-label]="label">
      <ol class="lines">
        @for (line of lines; track $index) {
          <li>
            <span class="code">
              @for (part of line.parts; track $index) {
                <span [class.mark]="part.unseen" [textContent]="part.text"></span>
              }
              @if (line.runs) {
                <span class="mark">↵</span>
              }
            </span>
          </li>
        }
      </ol>
    </div>
    <phx-form-buttons align="end">
      <button phxButton type="button" data-action="cancel" cdkFocusInitial (click)="close(false)">
        {{ labels.cancel }}
      </button>
      <button phxButton="danger" type="button" data-action="confirm" (click)="close(true)">
        {{ confirmLabel }}
      </button>
    </phx-form-buttons>
  `,
  styleUrl: './paste.component.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelTerminalPasteComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly ref = inject<PhxModalRef<boolean, string>>(PhxModalRef);

  protected readonly labels = inject(PHX_LABELS);
  protected readonly lines = pasteLines(inject<string>(PHX_MODAL_DATA));
  protected readonly text = this.i18n.t('keel.terminal.confirm.text', {
    count: this.lines.length,
  });
  protected readonly label = this.i18n.t('keel.terminal.confirm.list');
  protected readonly confirmLabel = this.i18n.t('keel.terminal.paste');

  protected close(confirmed: boolean): void {
    this.ref.close(confirmed);
  }
}
