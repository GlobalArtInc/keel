import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  inject,
  input,
  output,
} from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KeelMethodIconComponent } from '@globalart/keel/renderer';
import { METHOD_KINDS, METHOD_KIND_PREFIX, METHOD_SERVICES_KEY } from './method';

export interface MethodCard {
  kind: string;
  name: string;
}

const STEPS: Readonly<Record<string, number>> = {
  ArrowRight: 1,
  ArrowDown: 1,
  ArrowLeft: -1,
  ArrowUp: -1,
};

@Component({
  selector: 'keel-method-cards',
  imports: [KeelMethodIconComponent],
  template: `
    <div class="cards" role="radiogroup" [attr.aria-label]="label()">
      @for (card of cards(); track card.kind) {
        <button
          type="button"
          role="radio"
          class="card"
          [attr.data-kind]="card.kind"
          [attr.aria-checked]="card.kind === selected()"
          [attr.tabindex]="card.kind === selected() ? 0 : -1"
          (click)="chosen.emit(card.kind)"
          (keydown)="move($event, $index)"
        >
          <keel-method-icon [kind]="card.kind" />
          <span class="name">{{ card.name }}</span>
        </button>
      }
    </div>
  `,
  styles: `
    :host {
      display: block;
    }
    .cards {
      display: grid;
      grid-template-columns: repeat(4, minmax(0, 1fr));
      gap: 10px;
    }
    .card {
      display: flex;
      gap: 12px;
      align-items: center;
      min-width: 0;
      height: 56px;
      padding: 0 16px;
      font: var(--phx-heading-14);
      color: var(--phx-ink);
      text-align: start;
      cursor: pointer;
      background-color: transparent;
      border: 1px solid var(--phx-line-strong);
      border-radius: 10px;
    }
    .card[aria-checked='true'] {
      background-color: var(--phx-accent-soft);
      border-color: var(--phx-accent);
    }
    .card:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .name {
      min-width: 0;
      overflow-wrap: anywhere;
    }
    @media (max-width: 640px) {
      .cards {
        grid-template-columns: repeat(2, minmax(0, 1fr));
      }
      .card {
        gap: 10px;
        padding: 0 12px;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelMethodCardsComponent {
  readonly selected = input.required<string>();
  readonly chosen = output<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);

  protected readonly label = computed(() => this.i18n.t(METHOD_SERVICES_KEY));
  protected readonly cards = computed<MethodCard[]>(() =>
    METHOD_KINDS.map((kind) => ({ kind, name: this.i18n.t(`${METHOD_KIND_PREFIX}${kind}`) })),
  );

  protected move(event: KeyboardEvent, index: number): void {
    const step = STEPS[event.key];
    if (step === undefined) {
      return;
    }
    event.preventDefault();
    const next = (index + step + METHOD_KINDS.length) % METHOD_KINDS.length;
    this.element.nativeElement.querySelectorAll<HTMLButtonElement>('.card')[next]?.focus();
    this.chosen.emit(METHOD_KINDS[next] as string);
  }
}
