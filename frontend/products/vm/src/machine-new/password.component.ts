import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  PHX_MODAL_DATA,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxModalFooterComponent,
  PhxModalRef,
  PhxPropListComponent,
  type PhxProp,
} from '@globalart/phoenix-ui';

export interface MachinePassword {
  login: string;
  password: string;
}

@Component({
  selector: 'vm-machine-password',
  imports: [PhxBannerComponent, PhxButtonComponent, PhxModalFooterComponent, PhxPropListComponent],
  template: `
    <phx-banner status="warning">{{ t('vm.machine.new.password.warning') }}</phx-banner>
    <phx-prop-list [items]="items" />
    <phx-modal-footer>
      <button phxButton="primary" type="button" (click)="saved()">
        {{ t('vm.machine.new.password.saved') }}
      </button>
    </phx-modal-footer>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MachinePasswordComponent {
  private readonly i18n = inject(KeelI18n);
  private readonly ref = inject<PhxModalRef<void>>(PhxModalRef);
  private readonly data = inject(PHX_MODAL_DATA) as MachinePassword;

  protected readonly items: PhxProp[] = [
    {
      label: this.i18n.t('vm.machine.new.user'),
      value: this.data.login,
      copyable: true,
      mono: true,
    },
    {
      label: this.i18n.t('vm.machine.password'),
      value: this.data.password,
      copyable: true,
      mono: true,
    },
  ];

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected saved(): void {
    this.ref.close();
  }
}
