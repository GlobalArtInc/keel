import { ChangeDetectionStrategy, Component, signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import { PhxBannerComponent, PhxButtonComponent, PhxInputComponent } from '@globalart/phoenix-ui';
import { GuardChangeDialog, type ChangeData } from './dialog';
import { DIALOG_STYLES } from './dialog.styles';
import {
  KEYS,
  PORT_EDIT,
  addressesOf,
  canConfirm,
  choiceOf,
  narrows,
  type Choice,
  type Port,
} from './firewall';
import { GuardReachComponent } from './reach.component';

export interface EditData extends ChangeData {
  port: Port;
}

const CHOICES: readonly Choice[] = ['everyone', 'addresses', 'server'];

@Component({
  selector: 'keel-guard-edit',
  imports: [
    GuardReachComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxInputComponent,
    ReactiveFormsModule,
  ],
  template: `
    <form class="form" novalidate (submit)="$event.preventDefault(); submit()">
      <p class="text text_muted">{{ ports }}</p>
      @if (always !== null) {
        <p class="text text_muted" data-always>{{ always }}</p>
      }
      @if (overlaps !== null) {
        <p class="text text_muted" data-overlaps>{{ overlaps }}</p>
      }
      <keel-guard-reach
        [options]="choices"
        [(choice)]="choice"
        [addresses]="addresses"
        [entry]="data.entry"
      />
      <phx-input width="full" [formControl]="note" [label]="t(keys.note)" />
      @if (!confirms && narrowing()) {
        <phx-banner status="warning">{{ t(keys.trialOtherWay) }}</phx-banner>
      }
      @if (failure(); as failure) {
        <phx-banner status="danger" role="alert">{{ failure }}</phx-banner>
      }
      <div class="actions">
        <button phxButton type="button" class="cancel" [disabled]="busy()" (click)="cancel()">
          {{ cancelLabel }}
        </button>
        <button
          phxButton="primary"
          type="submit"
          class="submit"
          [loading]="busy()"
          [disabled]="nothing()"
        >
          {{ t(narrowing() ? keys.applyTrial : keys.apply) }}
        </button>
      </div>
    </form>
  `,
  styles: DIALOG_STYLES,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardEditComponent extends GuardChangeDialog<EditData> {
  protected readonly choices = CHOICES;
  protected readonly confirms = canConfirm(this.data.entry);
  readonly choice = signal<Choice>(choiceOf(this.data.port));
  readonly addresses = new FormControl((this.data.port.own?.addresses ?? []).join('\n'), {
    nonNullable: true,
  });
  readonly note = new FormControl(this.data.port.note, { nonNullable: true });
  private readonly typed = toSignal(this.addresses.valueChanges, {
    initialValue: this.addresses.value,
  });
  protected readonly ports =
    this.data.port.program === ''
      ? this.t(KEYS.editPorts, { ports: this.data.port.ports })
      : this.t(KEYS.editProgram, {
          ports: this.data.port.ports,
          program: this.data.port.program,
        });
  protected readonly always =
    this.data.port.alwaysFrom.length === 0
      ? null
      : this.t(KEYS.editAlways, { addresses: this.data.port.alwaysFrom.join(', ') });
  protected readonly overlaps =
    this.data.port.overlaps.length === 0
      ? null
      : this.t(KEYS.overlaps, { names: this.data.port.overlaps.join(', ') });

  protected narrowing(): boolean {
    return narrows(this.data.port, this.choice(), addressesOf(this.typed()));
  }

  protected nothing(): boolean {
    return this.choice() === 'server' && !this.data.port.isRule;
  }

  async submit(): Promise<void> {
    if (this.nothing()) {
      return;
    }
    const choice = this.choice();
    await this.send(PORT_EDIT, {
      id: this.data.port.id,
      revision: this.data.port.revision,
      openTo: choice,
      addresses: choice === 'addresses' ? addressesOf(this.addresses.value) : [],
      note: this.note.value,
    });
  }
}
