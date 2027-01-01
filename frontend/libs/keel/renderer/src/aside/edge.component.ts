import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  inject,
  input,
  signal,
} from '@angular/core';
import { KeelAsideWidth, WIDTH_STEP } from './width';

interface Grip {
  x: number;
  width: number;
  moved: boolean;
}

@Component({
  selector: 'keel-aside-edge',
  template: '',
  styles: `
    :host {
      position: absolute;
      inset-block: 0;
      inset-inline-start: -0.25rem;
      width: 0.75rem;
      z-index: 1;
      cursor: col-resize;
      touch-action: none;
    }
    :host::before {
      content: '';
      position: absolute;
      inset-block: 0;
      inset-inline-start: 3px;
      width: 2px;
      background: transparent;
      transition: background-color var(--phx-transition-fast);
    }
    :host::after {
      content: '';
      position: absolute;
      top: 50%;
      inset-inline-start: 1px;
      width: 6px;
      height: 44px;
      margin-top: -22px;
      border-radius: 3px;
      background: var(--phx-line-strong);
      transition: background-color var(--phx-transition-fast);
    }
    @media (any-pointer: coarse) {
      :host {
        width: 1.25rem;
      }
    }
    @media (hover: hover) {
      :host(:hover)::before {
        background: var(--phx-accent);
      }
      :host(:hover)::after {
        inset-inline-start: 0;
        width: 8px;
        height: 56px;
        margin-top: -28px;
        border-radius: 4px;
        background: var(--phx-accent);
        box-shadow: 0 0 0 3px var(--phx-ground);
      }
    }
    :host(.held)::before,
    :host(:focus-visible:not(.pointed))::before {
      inset-inline-start: 2px;
      width: 4px;
      background: var(--phx-accent);
    }
    :host(.held)::after,
    :host(:focus-visible:not(.pointed))::after {
      inset-inline-start: 0;
      width: 8px;
      height: 56px;
      margin-top: -28px;
      border-radius: 4px;
      background: var(--phx-accent);
      box-shadow: 0 0 0 3px var(--phx-ground);
    }
    :host(:focus-visible:not(.pointed)) {
      outline: 2px solid transparent;
      outline-offset: -2px;
    }
  `,
  host: {
    role: 'separator',
    tabindex: '0',
    'aria-orientation': 'vertical',
    '[attr.aria-label]': 'label()',
    '[attr.aria-valuenow]': 'width.size()',
    '[attr.aria-valuemin]': 'width.limits().min',
    '[attr.aria-valuemax]': 'width.limits().max',
    '[attr.aria-valuetext]': 'spoken()',
    '[class.held]': 'held()',
    '[class.pointed]': 'pointed()',
    '(pointerdown)': 'grab($event)',
    '(pointermove)': 'drag($event)',
    '(pointerup)': 'release()',
    '(pointercancel)': 'release()',
    '(lostpointercapture)': 'release()',
    '(dblclick)': 'width.reset()',
    '(keydown.arrowLeft)': 'nudge($event, 1)',
    '(keydown.arrowRight)': 'nudge($event, -1)',
    '(keydown.home)': 'place($event, width.limits().min)',
    '(keydown.end)': 'place($event, width.limits().max)',
    '(keydown)': 'pointed.set(false)',
    '(blur)': 'pointed.set(false)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAsideEdgeComponent {
  readonly label = input.required<string>();

  protected readonly width = inject(KeelAsideWidth);
  protected readonly held = signal(false);
  protected readonly pointed = signal(false);
  protected readonly spoken = computed(() => {
    const size = this.width.size();
    return size === null ? null : `${size} px`;
  });
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private grip: Grip | null = null;

  protected grab(event: PointerEvent): void {
    const width = this.width.size();
    if (event.button !== 0 || width === null) {
      return;
    }
    event.preventDefault();
    this.pointed.set(true);
    this.host.nativeElement.focus({ preventScroll: true });
    this.host.nativeElement.setPointerCapture?.(event.pointerId);
    this.grip = { x: event.clientX, width, moved: false };
    this.held.set(true);
  }

  protected drag(event: PointerEvent): void {
    const grip = this.grip;
    if (grip === null || (!grip.moved && event.clientX === grip.x)) {
      return;
    }
    grip.moved = true;
    this.width.resize(grip.width + grip.x - event.clientX);
  }

  protected release(): void {
    if (this.grip?.moved === true) {
      this.width.keep();
    }
    this.grip = null;
    this.held.set(false);
  }

  protected nudge(event: Event, direction: 1 | -1): void {
    const width = this.width.size();
    if (width !== null) {
      this.place(event, width + direction * WIDTH_STEP);
    }
  }

  protected place(event: Event, width: number): void {
    event.preventDefault();
    this.width.resize(width);
    this.width.keep();
  }
}
