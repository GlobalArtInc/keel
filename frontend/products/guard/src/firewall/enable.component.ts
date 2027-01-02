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
import {
  FIREWALL_ON,
  KEYS,
  addressesOf,
  canConfirm,
  choicesOf,
  type Choice,
  type Port,
} from './firewall';

export interface EnableData extends ChangeData {
  ports: Port[];
}

export interface EnableRow {
  port: Port;
  about: string;
  options: PhxSelectOption<Choice>[];
  choice: Choice;
  addresses: FormControl<string>;
}

const DATABASE = 'database';

@Component({
  selector: 'keel-guard-enable',
  imports: [
    PhxBannerComponent,
    PhxButtonComponent,
    PhxInputComponent,
    PhxSelectComponent,
    ReactiveFormsModule,
  ],
  template: `
    <form class="form" novalidate (submit)="$event.preventDefault(); submit()">
      <p class="text">{{ t(keys.enableText) }}</p>
      <ul class="rows">
        @for (row of rows(); track row.port.id) {
          <li class="row" [attr.data-port]="row.port.id">
            <div class="service">
              <span class="name">{{ row.port.name }}</span>
              <span class="about">{{ row.about }}</span>
            </div>
            <div class="answer">
              <phx-select
                width="full"
                [name]="row.port.name"
                [options]="row.options"
                [value]="row.choice"
                (change)="pick(row, $event)"
              />
              @if (row.choice === 'addresses') {
                <div class="field">
                  <label class="about" [for]="'guard-enable-' + row.port.id">
                    {{ t(keys.addressesHint) }}
                  </label>
                  <phx-input
                    multiline
                    width="full"
                    [id]="'guard-enable-' + row.port.id"
                    [rows]="2"
                    [formControl]="row.addresses"
                  />
                </div>
                @if (mine !== null) {
                  <button phxButton type="button" class="mine" (click)="addMine(row)">
                    {{ t(keys.mine) }}
                  </button>
                }
              }
              @if (row.choice === 'everyone' && row.port.mark === database) {
                <p class="warning" data-database>{{ t(keys.enableDatabase) }}</p>
              }
            </div>
          </li>
        }
      </ul>
      <p class="text text_muted">{{ t(keys.enableTrial) }}</p>
      @if (isClosedToNodes) {
        <p class="text text_muted" data-nodes>{{ t(keys.enableNodes) }}</p>
      }
      @if (!confirms) {
        <phx-banner status="warning">{{ t(keys.trialOtherWay) }}</phx-banner>
      }
      @if (failure(); as failure) {
        <phx-banner status="danger" role="alert">{{ failure }}</phx-banner>
      }
      <div class="actions">
        <button phxButton type="button" class="cancel" [disabled]="busy()" (click)="cancel()">
          {{ cancelLabel }}
        </button>
        <button phxButton="primary" type="submit" class="submit" [loading]="busy()">
          {{ t(keys.enableSubmit) }}
        </button>
      </div>
    </form>
  `,
  styles: [
    DIALOG_STYLES,
    `
      .rows {
        margin: 0;
        padding: 0;
        list-style: none;
      }
      .row {
        display: flex;
        flex-wrap: wrap;
        gap: 8px;
        align-items: flex-start;
        padding: 10px 0;
        border-top: 1px solid var(--phx-line);
      }
      .service {
        display: flex;
        flex: 1000 1 100px;
        flex-direction: column;
        min-width: 0;
      }
      .name {
        font: var(--phx-heading-14);
        overflow-wrap: anywhere;
      }
      .about {
        font: var(--phx-text-14);
        color: var(--phx-ink-muted);
        overflow-wrap: anywhere;
      }
      .answer {
        display: flex;
        flex: 1 1 190px;
        flex-direction: column;
        align-items: flex-start;
        gap: 6px;
        min-width: 0;
      }
      .answer phx-select,
      .field {
        align-self: stretch;
      }
      .field {
        display: flex;
        flex-direction: column;
        gap: 6px;
      }
      .warning {
        margin: 0;
        font: var(--phx-text-14);
        color: var(--phx-warning);
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardEnableComponent extends GuardChangeDialog<EnableData> {
  protected readonly database = DATABASE;
  protected readonly confirms = canConfirm(this.data.entry);
  protected readonly mine = this.data.entry.network ?? this.data.entry.address;
  protected readonly isClosedToNodes = !this.data.ports.some((port) => port.isAlwaysOpen);
  readonly rows = signal<EnableRow[]>(
    this.data.ports.map((port) => ({
      port,
      about: [port.ports, port.program].filter((part) => part !== '').join(' · '),
      options: choicesOf(port).map((choice) => ({
        value: choice,
        label: this.t(KEYS[choice]),
      })),
      choice: 'everyone',
      addresses: new FormControl('', { nonNullable: true }),
    })),
  );

  pick(row: EnableRow, value: unknown): void {
    const choice = row.options.find((option) => option.value === value)?.value;
    if (choice !== undefined) {
      this.rows.update((rows) =>
        rows.map((one) => (one.port.id === row.port.id ? { ...one, choice } : one)),
      );
    }
  }

  protected addMine(row: EnableRow): void {
    const listed = addressesOf(row.addresses.value);
    if (this.mine !== null && !listed.includes(this.mine)) {
      row.addresses.setValue([...listed, this.mine].join('\n'));
    }
  }

  async submit(): Promise<void> {
    const ports = this.rows().map((row) => ({
      id: row.port.id,
      openTo: row.choice,
      addresses: row.choice === 'addresses' ? addressesOf(row.addresses.value) : [],
    }));
    await this.send(FIREWALL_ON, { ports });
  }
}
