import { TestBed } from '@angular/core/testing';
import { KeelMethodIconComponent } from '@globalart/keel/renderer';
import { providePhoenixIcons } from '@globalart/phoenix-ui';

describe('KeelMethodIconComponent', () => {
  it.each([
    ['google', 'svg path[fill="#4285F4"]'],
    ['github', 'svg path[fill="currentColor"]'],
    ['passkey', 'svg.drawn'],
    ['lock', 'phx-icon .lucide-lock'],
    ['oidc', 'phx-icon .lucide-key-round'],
    ['something-new', 'phx-icon .lucide-key-round'],
  ])('draws %s and hides it from a screen reader', (kind, selector) => {
    TestBed.configureTestingModule({ providers: [providePhoenixIcons()] });
    const fixture = TestBed.createComponent(KeelMethodIconComponent);
    fixture.componentRef.setInput('kind', kind);
    fixture.detectChanges();
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector(selector)).not.toBeNull();
    expect(element.getAttribute('aria-hidden')).toBe('true');
  });
});
