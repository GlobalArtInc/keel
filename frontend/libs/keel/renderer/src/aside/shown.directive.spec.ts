import { Component, signal, viewChild } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelAsideShownDirective } from './shown.directive';

@Component({
  selector: 'keel-test-shown',
  imports: [KeelAsideShownDirective],
  template:
    '<div *keelAsideShown="open()" class="root"><section aria-modal="true"></section></div>',
})
class HostComponent {
  readonly open = signal(true);
  readonly shown = viewChild.required(KeelAsideShownDirective);
}

function animate(): () => Promise<void> {
  let finish = (): void => undefined;
  const finished = new Promise<void>((done) => (finish = () => done()));
  Object.defineProperty(Element.prototype, 'getAnimations', {
    configurable: true,
    value: () => [{ finished }],
  });
  return async () => {
    finish();
    await new Promise<void>((done) => setTimeout(done, 0));
  };
}

function start(): ComponentFixture<HostComponent> {
  const fixture = TestBed.createComponent(HostComponent);
  fixture.detectChanges();
  return fixture;
}

function set(fixture: ComponentFixture<HostComponent>, open: boolean): void {
  fixture.componentInstance.open.set(open);
  fixture.detectChanges();
}

function roots(fixture: ComponentFixture<HostComponent>): HTMLElement[] {
  return Array.from((fixture.nativeElement as HTMLElement).querySelectorAll<HTMLElement>('.root'));
}

describe('what is shown until it has moved away', () => {
  afterEach(() => {
    Reflect.deleteProperty(Element.prototype, 'getAnimations');
  });

  it('goes at once when nothing moves', () => {
    const fixture = start();

    set(fixture, false);

    expect(roots(fixture)).toEqual([]);
    expect(fixture.componentInstance.shown().leaving()).toBe(false);
  });

  it('stays inert until the movement is over', async () => {
    const fixture = start();
    const finish = animate();

    set(fixture, false);

    const [root] = roots(fixture);
    expect(root.hasAttribute('inert')).toBe(true);
    expect(root.classList).toContain('leaving');
    expect(root.querySelector('[aria-modal]')).toBeNull();
    expect(fixture.componentInstance.shown().leaving()).toBe(true);

    await finish();
    expect(roots(fixture)).toEqual([]);
    expect(fixture.componentInstance.shown().leaving()).toBe(false);
  });

  it('gives way to a new one, whose own movement a late end leaves alone', async () => {
    const fixture = start();
    const finishFirst = animate();
    set(fixture, false);
    const [old] = roots(fixture);

    set(fixture, true);
    const [fresh, ...others] = roots(fixture);
    expect(others).toEqual([]);
    expect(fresh).not.toBe(old);
    expect(fresh.hasAttribute('inert')).toBe(false);
    expect(fixture.componentInstance.shown().leaving()).toBe(false);

    animate();
    set(fixture, false);
    await finishFirst();
    expect(roots(fixture)).toEqual([fresh]);
    expect(fixture.componentInstance.shown().leaving()).toBe(true);
  });
});
