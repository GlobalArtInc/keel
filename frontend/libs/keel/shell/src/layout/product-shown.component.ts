import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import { namesOf } from './product-narrow';

const NAMED_AT_MOST = 3;
const WORDS = 'keel.shell.menu.';

@Component({
  selector: 'keel-product-shown',
  imports: [PhxButtonComponent],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div #line class="line" [class.empty]="names().length === 0" tabindex="-1">
      <span class="text" role="status">{{ text() }}</span>
      @if (names().length > 0) {
        <button phxButton type="button" data-action="show-all" (click)="clear(line)">
          {{ allLabel() }}
        </button>
      }
    </div>
  `,
  styles: `
    :host {
      display: block;
      min-width: 0;
    }
    .line {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      align-items: center;
      padding: 0 8px;
      margin-bottom: 8px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      outline: none;
    }
    .line.empty {
      height: 0;
      margin: 0;
      overflow: hidden;
    }
    .text {
      min-width: 0;
      overflow-wrap: anywhere;
    }
  `,
})
export class KeelProductShownComponent {
  private readonly i18n = inject(KeelI18n);

  readonly value = input.required<string>();
  readonly showAll = output<void>();

  protected readonly names = computed(() => namesOf(this.value()));
  protected readonly allLabel = computed(() => this.i18n.t(`${WORDS}narrow_show_all`));
  protected readonly text = computed(() => {
    const names = this.names();
    if (names.length === 0) {
      return '';
    }
    const listed = names.slice(0, NAMED_AT_MOST).join(', ');
    const count = names.length - NAMED_AT_MOST;
    return count > 0
      ? this.i18n.t(`${WORDS}narrow_only_more`, { names: listed, count })
      : this.i18n.t(`${WORDS}narrow_only`, { names: listed });
  });

  protected clear(line: HTMLElement): void {
    line.focus({ preventScroll: true });
    this.showAll.emit();
  }
}
