import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PHX_MODAL_DATA,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxModalRef,
} from '@globalart/phoenix-ui';
import { CANCEL_KEY, KEYS, canConfirm, type Entry, type Loss, type Party } from './firewall';

export interface ConsentData {
  losses: Loss[];
  entry: Entry;
}

export interface LossLine {
  name: string;
  text: string;
}

@Component({
  selector: 'keel-guard-consent',
  imports: [PhxBannerComponent, PhxButtonComponent, PhxCheckboxComponent],
  template: `
    <phx-banner status="danger">
      @for (line of lines; track $index) {
        <p class="line" data-loss>
          <strong>{{ line.name }}</strong> {{ line.text }}
        </p>
      }
    </phx-banner>
    <p class="line" data-way>{{ explanation }}</p>
    @for (party of parties; track party) {
      <phx-checkbox
        [label]="agreement(party)"
        [checked]="agreed().includes(party)"
        (checkedChange)="set(party, $event)"
      />
    }
    <div class="actions">
      <button phxButton="primary" type="button" class="cancel" (click)="cancel()">
        {{ cancelLabel }}
      </button>
      <button
        phxButton="danger"
        type="button"
        class="anyway"
        [disabled]="!complete()"
        (click)="agree()"
      >
        {{ submitLabel }}
      </button>
    </div>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
    }
    .line {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .line + .line {
      margin-top: 6px;
    }
    .actions {
      display: flex;
      flex-wrap: wrap;
      justify-content: flex-end;
      gap: 8px;
    }
    @media (max-width: 640px) {
      .actions button {
        flex: 1 1 100%;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardConsentComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly ref = inject<PhxModalRef<Party[], ConsentData>>(PhxModalRef);
  private readonly data = inject<ConsentData>(PHX_MODAL_DATA);

  readonly agreed = signal<Party[]>([]);
  protected readonly parties = [...new Set(this.data.losses.map((loss) => loss.who))];
  protected readonly lines = this.data.losses.map((loss) => this.line(loss));
  protected readonly complete = computed(() =>
    this.parties.every((party) => this.agreed().includes(party)),
  );
  protected readonly explanation = this.i18n.t(this.wayKey());
  protected readonly cancelLabel = this.i18n.t(CANCEL_KEY);
  protected readonly submitLabel = this.i18n.t(
    this.parties.length === 1 ? `${KEYS.anyway}.${this.parties[0]}` : KEYS.anywayMany,
  );

  protected agreement(party: Party): string {
    return this.i18n.t(`${KEYS.agree}.${party}`);
  }

  set(party: Party, checked: boolean): void {
    this.agreed.update((agreed) =>
      checked ? [...agreed, party] : agreed.filter((one) => one !== party),
    );
  }

  agree(): void {
    if (this.complete()) {
      this.ref.close(this.parties);
    }
  }

  cancel(): void {
    this.ref.close();
  }

  private line(loss: Loss): LossLine {
    const name = this.i18n.t(`${KEYS.service}.${loss.who}`);
    const address = loss.address;
    if (address === null) {
      return { name, text: this.i18n.t(KEYS.loseAll) };
    }
    if (loss.who === 'nodes') {
      return { name, text: this.i18n.t(KEYS.loseNodes, { address }) };
    }
    const isYours = address === this.data.entry.address;
    if (loss.who === 'ssh') {
      const key = isYours ? KEYS.loseYoursSession : KEYS.loseSession;
      return { name, text: this.i18n.t(key, { address }) };
    }
    return { name, text: this.i18n.t(isYours ? KEYS.loseYours : KEYS.loseOther, { address }) };
  }

  private wayKey(): string {
    const losesPanel = this.data.losses.some((loss) => loss.who === 'panel');
    if (!losesPanel && canConfirm(this.data.entry)) {
      return KEYS.loseStays;
    }
    return this.data.losses.some((loss) => loss.who === 'ssh') ? KEYS.loseConsole : KEYS.loseSsh;
  }
}
