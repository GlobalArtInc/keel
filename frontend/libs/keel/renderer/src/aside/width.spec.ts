import { ElementRef, Injector, runInInjectionContext, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { KeelBoot } from '@globalart/keel/client';
import { KeelAsideWidth, isNarrow, panelWidth, parseShare } from './width';

function panel(area: number): KeelAsideWidth {
  const injector = Injector.create({
    parent: TestBed.inject(Injector),
    providers: [KeelAsideWidth],
  });
  const width = injector.get(KeelAsideWidth);
  const scroller = document.body.appendChild(document.createElement('div'));
  scroller.style.overflowY = 'auto';
  scroller.getBoundingClientRect = () => ({ top: 0, left: 0, width: area, height: 800 }) as DOMRect;
  const host = scroller.appendChild(document.createElement('div'));
  const layer = signal(new ElementRef<HTMLElement>(document.createElement('div')));
  runInInjectionContext(injector, () => width.follow(host, layer));
  TestBed.flushEffects();
  return width;
}

describe('the width of the panel', () => {
  it('takes 53% of the area by default, from 560 to 880', () => {
    expect(panelWidth(1180, null)).toBe(625);
    expect(panelWidth(1010, null)).toBe(560);
    expect(panelWidth(1920, null)).toBe(880);
  });

  it('keeps a chosen share between 480 and what leaves 440 of the list', () => {
    expect(panelWidth(1200, 0.5)).toBe(600);
    expect(panelWidth(1200, 0.1)).toBe(480);
    expect(panelWidth(1200, 0.9)).toBe(760);
  });

  it('reads anything but a share between nothing and all as no choice', () => {
    expect(parseShare('{"share":0.4}')).toBe(0.4);
    const spoiled = [
      null,
      '',
      'nonsense',
      '0.4',
      '[0.4]',
      '{}',
      '{"share":"0.4"}',
      '{"share":0}',
      '{"share":1}',
      '{"share":-0.4}',
    ];
    for (const text of spoiled) {
      expect(parseShare(text)).toBeNull();
    }
  });

  it('is narrow below 1010 of a measured area', () => {
    expect(isNarrow(1009)).toBe(true);
    expect(isNarrow(1010)).toBe(false);
    expect(isNarrow(0)).toBe(false);
  });
});

describe('the width of the panels of one person', () => {
  beforeEach(() => {
    localStorage.clear();
    TestBed.configureTestingModule({
      providers: [{ provide: KeelBoot, useValue: { principal: signal({ id: 'p1' }) } }],
    });
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    document.body.replaceChildren();
    localStorage.clear();
  });

  it('is one share, held by every panel to the limits of its own area', () => {
    const wide = panel(1440);
    const small = panel(1200);

    wide.resize(1000);

    expect(wide.size()).toBe(1000);
    expect(small.size()).toBe(760);
  });

  it('follows what another tab of the browser has stored', () => {
    const held = panel(1440);
    expect(held.size()).toBe(763);

    localStorage.setItem('keel.aside.v1.p1', JSON.stringify({ share: 0.5 }));
    window.dispatchEvent(new StorageEvent('storage', { key: 'keel.aside.v1.p1' }));

    expect(held.size()).toBe(720);
  });
});
