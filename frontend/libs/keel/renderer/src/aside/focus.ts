import { DOCUMENT } from '@angular/common';
import { afterRenderEffect, inject, untracked, type ElementRef, type Signal } from '@angular/core';

const TYPING = 'input, textarea, select, [contenteditable]';
const MODAL = '.cdk-overlay-container [aria-modal="true"]';

export function followFocus(
  panel: Signal<ElementRef<HTMLElement> | undefined>,
  content: Signal<unknown>,
  row: Signal<string | null>,
  giveBack: (row: string) => void,
): void {
  const document = inject(DOCUMENT);
  let held: string | null = null;
  afterRenderEffect(() => {
    const element = panel()?.nativeElement;
    const current = row();
    content();
    untracked(() => {
      const active = document.activeElement;
      const lost = active === null || active === document.body;
      if (element === undefined) {
        const left = held;
        held = null;
        if (left !== null && lost) {
          giveBack(left);
        }
        return;
      }
      if ((held === null || lost) && !element.contains(active)) {
        element.focus({ preventScroll: true });
      }
      held = current ?? held;
    });
  });
}

export function isEscapeForPanel(event: Event, host: HTMLElement): boolean {
  const document = host.ownerDocument;
  const target = event.target;
  return (
    !event.defaultPrevented &&
    document.querySelector(MODAL) === null &&
    target instanceof Element &&
    (target === document.body || host.contains(target)) &&
    target.closest(TYPING) === null
  );
}
