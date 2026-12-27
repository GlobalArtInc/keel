import {
  Directive,
  TemplateRef,
  ViewContainerRef,
  inject,
  input,
  signal,
  type EmbeddedViewRef,
  type OnChanges,
  type OnDestroy,
} from '@angular/core';

function sendAway(root: HTMLElement): Animation[] {
  const active = root.ownerDocument.activeElement;
  if ((active instanceof HTMLElement || active instanceof SVGElement) && root.contains(active)) {
    active.blur();
  }
  root.setAttribute('inert', '');
  root.classList.add('leaving');
  root.querySelector('[aria-modal]')?.removeAttribute('aria-modal');
  return [root, ...root.children].flatMap((element) => element.getAnimations?.() ?? []);
}

@Directive({ selector: '[keelAsideShown]' })
export class KeelAsideShownDirective implements OnChanges, OnDestroy {
  readonly keelAsideShown = input.required<boolean>();

  private readonly template = inject<TemplateRef<unknown>>(TemplateRef);
  private readonly container = inject(ViewContainerRef);
  private readonly moving = signal(false);
  private current: EmbeddedViewRef<unknown> | null = null;
  private gone: EmbeddedViewRef<unknown> | null = null;

  readonly leaving = this.moving.asReadonly();

  ngOnChanges(): void {
    if (this.keelAsideShown()) {
      this.show();
    } else {
      this.hide();
    }
  }

  ngOnDestroy(): void {
    this.gone = null;
  }

  private show(): void {
    if (this.gone !== null) {
      this.remove(this.gone);
    }
    this.current ??= this.container.createEmbeddedView(this.template);
  }

  private hide(): void {
    const view = this.current;
    if (view === null) {
      return;
    }
    this.current = null;
    const roots = view.rootNodes.filter((node): node is HTMLElement => node instanceof HTMLElement);
    view.detach();
    const animations = roots.flatMap(sendAway);
    if (animations.length === 0) {
      view.destroy();
      return;
    }
    this.gone = view;
    this.moving.set(true);
    void Promise.allSettled(animations.map((animation) => animation.finished)).then(() =>
      this.remove(view),
    );
  }

  private remove(view: EmbeddedViewRef<unknown>): void {
    if (!view.destroyed) {
      view.destroy();
    }
    if (this.gone === view) {
      this.gone = null;
      this.moving.set(false);
    }
  }
}
