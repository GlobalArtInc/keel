import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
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
      inset-inline-start: 0;
      width: 0.5rem;
      z-index: 1;
      cursor: col-resize;
      touch-action: none;
    }
    :host(:hover),
    :host(.held) {
      background: var(--phx-border);
    }
    :host(:focus-visible) {
      background: var(--phx-border);
      outline: var(--phx-focus-ring);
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
    '[class.held]': 'held()',
    '(pointerdown)': 'grab($event)',
    '(pointermove)': 'drag($event)',
    '(pointerup)': 'release()',
    '(pointercancel)': 'release()',
    '(lostpointercapture)': 'release()',
    '(dblclick)': 'width.reset()',
    '(keydown.arrowLeft)': 'nudge($event, 1)',
    '(keydown.arrowRight)': 'nudge($event, -1)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelAsideEdgeComponent {
  readonly label = input.required<string>();

  protected readonly width = inject(KeelAsideWidth);
  protected readonly held = signal(false);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private grip: Grip | null = null;

  protected grab(event: PointerEvent): void {
    const width = this.width.size();
    if (event.button !== 0 || width === null) {
      return;
    }
    event.preventDefault();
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
    if (width === null) {
      return;
    }
    event.preventDefault();
    this.width.resize(width + direction * WIDTH_STEP);
    this.width.keep();
  }
}
