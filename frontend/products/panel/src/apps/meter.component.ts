import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { KEYS, sizeText } from './apps';

export interface MeterAmounts {
  capacity: number;
  used: number;
  add: number;
}

export interface MeterShown {
  total: string;
  used: string;
  add: string;
  left: string | null;
  over: boolean;
  usedShare: number;
  addShare: number;
}

const WHOLE = 100;

@Component({
  selector: 'panel-app-meter',
  template: `
    <div class="caption">
      <span class="name">{{ name() }}</span>
      @if (shown(); as meter) {
        <span class="total">{{ meter.total }}</span>
      }
    </div>
    @if (shown(); as meter) {
      <div class="bar" aria-hidden="true">
        <i class="used" [style.width.%]="meter.usedShare"></i>
        <i class="add" [class.over]="meter.over" [style.width.%]="meter.addShare"></i>
      </div>
      <ul class="legend">
        <li data-used><i class="used"></i>{{ meter.used }}</li>
        <li data-add><i class="add" [class.over]="meter.over"></i>{{ meter.add }}</li>
        @if (meter.left; as left) {
          <li data-left><i class="left"></i>{{ left }}</li>
        }
      </ul>
    } @else {
      <p class="unknown">{{ unknown() }}</p>
    }
  `,
  styles: `
    :host {
      display: block;
    }
    .caption {
      display: flex;
      gap: 12px;
      justify-content: space-between;
    }
    .total,
    .unknown {
      color: var(--phx-ink-muted);
    }
    .unknown {
      margin: 6px 0 0;
    }
    .bar {
      display: flex;
      gap: 2px;
      height: 12px;
      margin: 9px 0 10px;
      overflow: hidden;
      background-color: var(--phx-ground-deep);
      border-radius: 6px;
    }
    .bar i {
      display: block;
    }
    .used {
      background-color: var(--phx-ink-disabled);
    }
    .add {
      background-color: var(--phx-accent);
    }
    .add.over {
      background-color: var(--phx-danger);
    }
    .left {
      background-color: var(--phx-ground-deep);
    }
    .legend {
      display: flex;
      flex-wrap: wrap;
      gap: 4px 16px;
      margin: 0;
      padding: 0;
      color: var(--phx-ink-muted);
      list-style: none;
    }
    .legend li {
      display: inline-flex;
      gap: 7px;
      align-items: center;
    }
    .legend i {
      width: 10px;
      height: 10px;
      border-radius: 3px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppMeterComponent {
  private readonly i18n = inject(KeelI18n);

  readonly name = input.required<string>();
  readonly amounts = input.required<MeterAmounts | null>();
  readonly addKey = input.required<string>();
  readonly app = input.required<string>();
  readonly unknownText = input<string | null>(null);

  protected readonly unknown = computed(() => this.unknownText() ?? this.i18n.t(KEYS.meterUnknown));

  protected readonly shown = computed<MeterShown | null>(() => {
    const amounts = this.amounts();
    if (amounts === null || amounts.capacity <= 0) {
      return null;
    }
    const { capacity, used, add } = amounts;
    const over = used + add > capacity;
    const usedShare = Math.min((used / capacity) * WHOLE, WHOLE);
    const words = this.i18n;
    const size = sizeText(words, add);
    return {
      total: words.t(KEYS.meterTotal, { size: sizeText(words, capacity) }),
      used: words.t(KEYS.meterUsed, { size: sizeText(words, used) }),
      add: over
        ? words.t(KEYS.meterLacks, { size })
        : words.t(this.addKey(), { app: this.app(), size }),
      left: over ? null : words.t(KEYS.meterLeft, { size: sizeText(words, capacity - used - add) }),
      over,
      usedShare,
      addShare: Math.min((add / capacity) * WHOLE, WHOLE - usedShare),
    };
  });
}
