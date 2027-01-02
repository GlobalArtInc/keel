import { DOCUMENT } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { KeelNoteBodyComponent } from '@globalart/keel/forms';
import { DAY_FORMAT } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxFormFooterComponent,
  PhxFormRowComponent,
  PhxFormSectionComponent,
  PhxFormSheetComponent,
  PhxPropListComponent,
  type PhxFormSheetCanClose,
  type PhxProp,
} from '@globalart/phoenix-ui';
import {
  addressOf,
  configurationOf,
  expiryOf,
  inDays,
  shownNet,
  type IssuedToken,
} from './assistant';
import { KeelAssistantRightsComponent } from './assistant-rights.component';

export interface IssuedFact {
  id: string;
  label: string;
  value: string;
}

const WORD_PREFIX = 'auth.assistant.';

@Component({
  selector: 'keel-assistant-issued',
  imports: [
    KeelAssistantRightsComponent,
    KeelNoteBodyComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxFormFooterComponent,
    PhxFormRowComponent,
    PhxFormSectionComponent,
    PhxFormSheetComponent,
    PhxPropListComponent,
  ],
  template: `
    <phx-form-sheet [title]="word('once.title')" [canClose]="canClose()" (closed)="closed.emit()">
      <phx-banner status="warning" role="alert" [title]="word('once.warnTitle')">
        <p class="line">{{ word('once.warnText') }}</p>
      </phx-banner>
      <phx-prop-list class="secrets" [items]="secrets()" [label]="word('token')" stacked />
      <phx-banner status="info" role="note" data-certificate>
        <p class="line">{{ word('once.certificate') }}</p>
      </phx-banner>
      <phx-form-section [title]="word('once.config')">
        <keel-note-body tone="info" [text]="word('once.configHelp')" [command]="configuration()" />
      </phx-form-section>
      <phx-form-section [title]="word('once.issued')">
        @for (fact of leading(); track fact.id) {
          <phx-form-row [label]="fact.label">
            <span class="fact" [attr.data-fact]="fact.id">{{ fact.value }}</span>
          </phx-form-row>
        }
        <phx-form-row [label]="word('column.rights')">
          <keel-assistant-rights [rights]="issued().rights" />
        </phx-form-row>
        @for (fact of trailing(); track fact.id) {
          <phx-form-row [label]="fact.label">
            <span class="fact" [attr.data-fact]="fact.id">{{ fact.value }}</span>
          </phx-form-row>
        }
      </phx-form-section>
      <phx-form-footer>
        <button phxButton="primary" type="button" class="done" (click)="done.emit()">
          {{ word('once.done') }}
        </button>
      </phx-form-footer>
    </phx-form-sheet>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    phx-form-sheet {
      flex: 1 1 auto;
      min-height: 0;
    }
    .line {
      margin: 0;
      overflow-wrap: anywhere;
    }
    .fact {
      display: flex;
      align-items: center;
      min-height: var(--phx-control-height);
      overflow-wrap: anywhere;
    }
    phx-form-section {
      padding-top: 20px;
      border-top: 1px solid var(--phx-line);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAssistantIssuedComponent {
  readonly issued = input.required<IssuedToken>();
  readonly canClose = input<PhxFormSheetCanClose | null>(null);
  readonly done = output<void>();
  readonly closed = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly document = inject(DOCUMENT);
  private readonly now = new Date();

  private readonly address = computed(() => addressOf(this.document.location.origin));
  protected readonly configuration = computed(() =>
    configurationOf(this.address(), this.issued().token),
  );
  protected readonly secrets = computed<PhxProp[]>(() => [
    { label: this.word('token'), value: this.issued().token, copyable: true, mono: true },
    { label: this.word('once.address'), value: this.address(), copyable: true, mono: true },
  ]);
  protected readonly leading = computed<IssuedFact[]>(() => [
    { id: 'name', label: this.word('name'), value: this.issued().name },
    { id: 'user', label: this.word('principalId'), value: this.issued().user },
  ]);
  protected readonly trailing = computed<IssuedFact[]>(() => {
    const { expiresAt, nets } = this.issued();
    const { days } = expiryOf(expiresAt, this.now);
    const date = this.dates.format(expiresAt, DAY_FORMAT);
    return [
      {
        id: 'expires',
        label: this.word('expiresAt'),
        value: `${date}, ${inDays(this.dates.locale(), days)}`,
      },
      {
        id: 'nets',
        label: this.word('ipAllow'),
        value: nets.length === 0 ? this.word('placeholder.ipAllow') : nets.map(shownNet).join(', '),
      },
    ];
  });

  protected word(name: string): string {
    return this.i18n.t(`${WORD_PREFIX}${name}`);
  }
}
