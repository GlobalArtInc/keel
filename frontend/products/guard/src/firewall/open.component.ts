import { ChangeDetectionStrategy, Component, signal } from '@angular/core';
import { FormControl, ReactiveFormsModule } from '@angular/forms';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxInputComponent,
  PhxSelectComponent,
  type PhxSelectOption,
} from '@globalart/phoenix-ui';
import { GuardChangeDialog, type ChangeData } from './dialog';
import { DIALOG_STYLES } from './dialog.styles';
import { KEYS, PORT_OPEN, addressesOf, type Choice } from './firewall';
import { GuardReachComponent } from './reach.component';

export const CUSTOM = 'custom';

const SERVICES = ['ssh', 'panel', 'nodes', 'web', 'mail', 'dns', 'ftp'];
const CHOICES: readonly Choice[] = ['everyone', 'addresses'];
const PROTOCOLS: PhxSelectOption<string>[] = [
  { value: 'tcp', label: 'TCP' },
  { value: 'udp', label: 'UDP' },
];

@Component({
  selector: 'keel-guard-open',
  imports: [
    GuardReachComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxInputComponent,
    PhxSelectComponent,
    ReactiveFormsModule,
  ],
  template: `
    <form class="form" novalidate (submit)="$event.preventDefault(); submit()">
      <phx-select
        width="full"
        [label]="t(keys.openService)"
        [options]="services"
        [value]="service()"
        (change)="pickService($event)"
      />
      @if (service() === custom) {
        <phx-select
          width="full"
          [label]="t(keys.openProtocol)"
          [options]="protocols"
          [value]="protocol()"
          (change)="pickProtocol($event)"
        />
        <phx-input
          width="full"
          [formControl]="ports"
          [label]="t(keys.openPorts)"
          [hint]="t(keys.openPortsHint)"
        />
      }
      <keel-guard-reach
        [options]="choices"
        [(choice)]="choice"
        [addresses]="addresses"
        [entry]="data.entry"
      />
      <phx-input width="full" [formControl]="note" [label]="t(keys.note)" />
      @if (failure(); as failure) {
        <phx-banner status="danger" role="alert">{{ failure }}</phx-banner>
      }
      <div class="actions">
        <button phxButton type="button" class="cancel" [disabled]="busy()" (click)="cancel()">
          {{ cancelLabel }}
        </button>
        <button phxButton="primary" type="submit" class="submit" [loading]="busy()">
          {{ t(keys.openSubmit) }}
        </button>
      </div>
    </form>
  `,
  styles: DIALOG_STYLES,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardOpenComponent extends GuardChangeDialog<ChangeData> {
  protected readonly custom = CUSTOM;
  protected readonly choices = CHOICES;
  protected readonly protocols = PROTOCOLS;
  protected readonly services: PhxSelectOption<string>[] = [
    ...SERVICES.map((id) => ({ value: id, label: this.t(`${KEYS.service}.${id}`) })),
    { value: CUSTOM, label: this.t(KEYS.openCustom) },
  ];
  readonly service = signal(CUSTOM);
  readonly protocol = signal('tcp');
  readonly choice = signal<Choice>('everyone');
  readonly ports = new FormControl('', { nonNullable: true });
  readonly addresses = new FormControl('', { nonNullable: true });
  readonly note = new FormControl('', { nonNullable: true });

  protected pickService(value: unknown): void {
    if (typeof value === 'string') {
      this.service.set(value);
    }
  }

  protected pickProtocol(value: unknown): void {
    if (typeof value === 'string') {
      this.protocol.set(value);
    }
  }

  async submit(): Promise<void> {
    const choice = this.choice();
    const service = this.service();
    const what =
      service === CUSTOM ? { protocol: this.protocol(), ports: this.ports.value } : { service };
    await this.send(PORT_OPEN, {
      ...what,
      openTo: choice,
      addresses: choice === 'addresses' ? addressesOf(this.addresses.value) : [],
      note: this.note.value,
    });
  }
}
