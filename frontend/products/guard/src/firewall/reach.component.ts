import { ChangeDetectionStrategy, Component, inject, input, model } from '@angular/core';
import { ReactiveFormsModule, type FormControl } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent, PhxInputComponent, PhxRadioComponent } from '@globalart/phoenix-ui';
import { KEYS, addressesOf, type Choice, type Entry } from './firewall';

let radios = 0;

@Component({
  selector: 'keel-guard-reach',
  imports: [ReactiveFormsModule, PhxButtonComponent, PhxInputComponent, PhxRadioComponent],
  template: `
    <fieldset class="reach">
      <legend class="legend">{{ t(keys.who) }}</legend>
      @for (option of options(); track option) {
        <phx-radio
          [value]="option"
          [name]="name"
          [label]="t(labelKey(option))"
          [checked]="choice() === option"
          [attr.data-choice]="option"
          (change)="choice.set(option)"
        />
        @if (option === 'addresses' && choice() === 'addresses') {
          <div class="addresses">
            <div class="field">
              <label class="hint" [for]="fieldId">{{ t(keys.addressesHint) }}</label>
              <phx-input
                multiline
                width="full"
                [id]="fieldId"
                [rows]="3"
                [formControl]="addresses()"
              />
            </div>
            @if (entry().address !== null) {
              <button phxButton type="button" class="mine" (click)="addMine()">
                {{ t(keys.mine) }}
              </button>
            }
          </div>
        }
      }
    </fieldset>
  `,
  styles: `
    :host {
      display: block;
    }
    .reach {
      display: flex;
      flex-direction: column;
      gap: 12px;
      min-width: 0;
      margin: 0;
      padding: 0;
      border: 0;
    }
    .legend {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    .addresses {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 8px;
      padding-left: 32px;
    }
    .field {
      display: flex;
      flex-direction: column;
      align-self: stretch;
      gap: 6px;
    }
    .hint {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardReachComponent {
  private readonly i18n = inject(KeelI18n);

  readonly options = input.required<readonly Choice[]>();
  readonly choice = model.required<Choice>();
  readonly addresses = input.required<FormControl<string>>();
  readonly entry = input.required<Entry>();
  protected readonly keys = KEYS;
  protected readonly name = `guard-reach-${++radios}`;
  protected readonly fieldId = `${this.name}-addresses`;

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected labelKey(option: Choice): string {
    return KEYS[option];
  }

  addMine(): void {
    const mine = this.entry().network ?? this.entry().address;
    const listed = addressesOf(this.addresses().value);
    if (mine !== null && !listed.includes(mine)) {
      this.addresses().setValue([...listed, mine].join('\n'));
    }
  }
}
