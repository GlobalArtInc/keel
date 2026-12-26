import { DOCUMENT } from '@angular/common';
import {
  DestroyRef,
  Injectable,
  computed,
  effect,
  inject,
  linkedSignal,
  signal,
  untracked,
  type ElementRef,
  type Signal,
} from '@angular/core';
import { KeelBoot } from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';

export const ASIDE_STORAGE_PREFIX = 'keel.aside.v1.';
export const WIDTH_STEP = 32;

const NARROW_BELOW = 1010;
const PANEL_MIN = 480;
const LIST_MIN = 440;
const DEFAULT_SHARE = 0.53;
const DEFAULT_MIN = 560;
const DEFAULT_MAX = 880;

export interface WidthLimits {
  min: number;
  max: number;
}

function clamp(value: number, { min, max }: WidthLimits): number {
  return Math.min(max, Math.max(min, value));
}

export function isNarrow(area: number): boolean {
  return area > 0 && area < NARROW_BELOW;
}

export function widthLimits(area: number): WidthLimits {
  return { min: PANEL_MIN, max: Math.max(PANEL_MIN, Math.floor(area - LIST_MIN)) };
}

export function panelWidth(area: number, share: number | null): number {
  const width =
    share === null
      ? clamp(area * DEFAULT_SHARE, { min: DEFAULT_MIN, max: DEFAULT_MAX })
      : clamp(area * share, widthLimits(area));
  return Math.round(width);
}

export function parseShare(text: string | null): number | null {
  if (text === null) {
    return null;
  }
  try {
    const held: unknown = JSON.parse(text);
    const share = isObject(held) ? held['share'] : null;
    return typeof share === 'number' && share > 0 && share < 1 ? share : null;
  } catch {
    return null;
  }
}

function readShare(key: string | null): number | null {
  if (key === null) {
    return null;
  }
  try {
    return parseShare(localStorage.getItem(key));
  } catch {
    return null;
  }
}

function writeShare(key: string, share: number | null): void {
  try {
    if (share === null) {
      localStorage.removeItem(key);
    } else {
      localStorage.setItem(key, JSON.stringify({ share }));
    }
  } catch {
    return;
  }
}

function areaOf(element: HTMLElement): HTMLElement | null {
  let parent = element.parentElement;
  while (parent !== null) {
    const { overflowY } = getComputedStyle(parent);
    if (overflowY === 'auto' || overflowY === 'scroll') {
      break;
    }
    parent = parent.parentElement;
  }
  return parent;
}

@Injectable({ providedIn: 'root' })
export class KeelAsideShare {
  private readonly boot = inject(KeelBoot);
  private readonly key = computed(() => {
    const principal = this.boot.principal();
    return principal === null ? null : `${ASIDE_STORAGE_PREFIX}${principal.id}`;
  });
  private readonly share = linkedSignal(() => readShare(this.key()));

  readonly value = this.share.asReadonly();

  constructor() {
    const view = inject(DOCUMENT).defaultView;
    const heard = (event: StorageEvent): void => {
      const key = untracked(this.key);
      if (key !== null && (event.key === key || event.key === null)) {
        this.share.set(readShare(key));
      }
    };
    view?.addEventListener('storage', heard);
    inject(DestroyRef).onDestroy(() => view?.removeEventListener('storage', heard));
  }

  set(share: number): void {
    this.share.set(share);
  }

  keep(): void {
    const key = this.key();
    if (key !== null) {
      writeShare(key, this.share());
    }
  }

  reset(): void {
    this.share.set(null);
    this.keep();
  }
}

@Injectable()
export class KeelAsideWidth {
  private readonly shared = inject(KeelAsideShare);
  private readonly area = signal(0);

  readonly narrow = computed(() => isNarrow(this.area()));
  readonly limits = computed(() => widthLimits(this.area()));
  readonly size = computed(() => {
    const area = this.area();
    return area > 0 && !isNarrow(area) ? panelWidth(area, this.shared.value()) : null;
  });

  follow(host: HTMLElement, layer: Signal<ElementRef<HTMLElement> | undefined>): void {
    effect((onCleanup) => {
      const element = layer()?.nativeElement;
      const area = element === undefined ? null : areaOf(host);
      if (element === undefined || area === null) {
        return;
      }
      const place = (): void => {
        const { top, left, width, height } = area.getBoundingClientRect();
        Object.assign(element.style, {
          top: `${top}px`,
          left: `${left}px`,
          width: `${width}px`,
          height: `${height}px`,
          right: 'auto',
          bottom: 'auto',
        });
        this.area.set(width);
      };
      place();
      if (typeof ResizeObserver !== 'undefined') {
        const watch = new ResizeObserver(place);
        watch.observe(area);
        onCleanup(() => watch.disconnect());
      }
    });
  }

  resize(width: number): void {
    const area = this.area();
    if (area > 0) {
      this.shared.set(clamp(width, widthLimits(area)) / area);
    }
  }

  keep(): void {
    this.shared.keep();
  }

  reset(): void {
    this.shared.reset();
  }
}
