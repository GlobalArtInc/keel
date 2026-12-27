import { ChangeDetectionStrategy, Component, input, output } from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { PhxButtonComponent, PhxPasswordComponent } from '@globalart/phoenix-ui';

export type SecretKind = 'answer' | 'kubeconfig';

@Component({
  selector: 'keel-kube-secret',
  imports: [ReactiveFormsModule, PhxButtonComponent, PhxPasswordComponent],
  template: `
    <phx-password
      [class]="kind()"
      [formControl]="control()"
      required
      autocomplete="off"
      [error]="error()"
      (paste)="paste($event)"
      (drop)="drop($event)"
      width="full"
    />
    @if (choose(); as text) {
      <div class="buttons">
        <input
          #picker
          class="picker"
          type="file"
          tabindex="-1"
          aria-hidden="true"
          (change)="picked.emit($event)"
        />
        <button phxButton type="button" icon="upload" class="choose" (click)="picker.click()">
          {{ text }}
        </button>
      </div>
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-width: 0;
    }
    .buttons {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .picker {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      opacity: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeSecretComponent {
  readonly kind = input.required<SecretKind>();
  readonly control = input.required<FormControl<string>>();
  readonly error = input<string | null>(null);
  readonly choose = input<string | null>(null);
  readonly picked = output<Event>();

  paste(event: ClipboardEvent): void {
    this.take(event, event.clipboardData);
  }

  drop(event: DragEvent): void {
    this.take(event, event.dataTransfer);
  }

  private take(event: Event, data: DataTransfer | null): void {
    const text = data?.getData('text/plain');
    if (!text) {
      return;
    }
    event.preventDefault();
    this.control().setValue(text);
  }
}
