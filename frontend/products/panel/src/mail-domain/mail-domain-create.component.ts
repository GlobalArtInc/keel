import { ChangeDetectionStrategy, Component, computed, inject, viewChild } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import type { Saved } from '@globalart/keel/forms';
import {
  DONE_KEY,
  KEEL_WORKSPACE,
  KeelFormScreenComponent,
  KeelNavigation,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import type { Descriptor } from '@globalart/keel/meta';
import { PhxToastService } from '@globalart/phoenix-ui';
import { MAIL_CHECK, MAIL_CREATE } from './mail-domain';

interface Created {
  id: string;
  needsRecords: boolean;
}

function described(descriptor: Descriptor | undefined): Descriptor {
  if (descriptor === undefined) {
    throw new TypeError(`${MAIL_CREATE} has no descriptor`);
  }
  return descriptor;
}

@Component({
  selector: 'panel-mail-domain-create',
  imports: [KeelFormScreenComponent],
  template: `
    <keel-form-screen
      [descriptor]="descriptor"
      [params]="params"
      [closable]="closable()"
      [canClose]="confirmDismiss"
      (saved)="finish($event)"
      (closed)="leave()"
    />
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MailDomainCreateComponent {
  private readonly context = injectKeelViewContext();
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly form = viewChild(KeelFormScreenComponent);

  protected readonly descriptor = described(this.context.descriptor);
  protected readonly params = this.context.params;
  protected readonly closable = computed(() => this.workspace?.canLeave() ?? true);

  protected readonly confirmDismiss = (): boolean | Promise<boolean> =>
    !this.unsaved() || (this.workspace?.confirmDiscard?.() ?? true);

  unsaved(): boolean {
    return this.form()?.unsaved() === true;
  }

  protected finish(envelope: Saved): void {
    const action = this.i18n.t(this.descriptor.ui?.title ?? this.descriptor.name);
    this.toasts.success(this.i18n.t(DONE_KEY, { action }));
    const created = envelope.data as Created;
    if (created.needsRecords) {
      void this.navigation.replace({ screen: MAIL_CHECK, params: { id: created.id } });
    } else {
      this.navigation.leave();
    }
  }

  protected leave(): void {
    this.navigation.leave();
  }
}
