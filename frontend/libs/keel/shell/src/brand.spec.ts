import { TestBed } from '@angular/core/testing';
import { KeelBrandComponent, type BrandSize } from './layout/brand.component';
import type { BrandView } from './layout/sidebar';

const MARKED: BrandView = {
  name: 'KeelDNS',
  logo: '/brand/logo.svg',
  mark: '/brand/mark.svg',
  initial: 'K',
};

function render(brand: BrandView, size: BrandSize): HTMLElement {
  const fixture = TestBed.createComponent(KeelBrandComponent);
  fixture.componentRef.setInput('brand', brand);
  fixture.componentRef.setInput('size', size);
  fixture.detectChanges();
  return fixture.nativeElement;
}

describe('keel-brand', () => {
  it('with a mark draws it through a mask beside the name and no picture', () => {
    const element = render(MARKED, 'menu');
    const sign = element.querySelector<HTMLElement>('.sign');
    expect(sign?.getAttribute('aria-hidden')).toBe('true');
    expect(sign?.style.getPropertyValue('--keel-brand-mark')).toBe('url("/brand/mark.svg")');
    expect(element.querySelector('.brand')?.textContent).toBe('KeelDNS');
    expect(element.querySelector('.brand')?.getAttribute('title')).toBe('KeelDNS');
    expect(element.querySelector('img')).toBeNull();
  });

  it('without a mark shows the logo picture named by the brand', () => {
    const element = render({ ...MARKED, mark: null }, 'page');
    expect(element.querySelector('img')?.getAttribute('src')).toBe('/brand/logo.svg');
    expect(element.querySelector('img')?.getAttribute('alt')).toBe('KeelDNS');
    expect(element.querySelector('.sign')).toBeNull();
    expect(element.querySelector('.brand')).toBeNull();
  });

  it('with neither shows the name alone', () => {
    const element = render({ ...MARKED, mark: null, logo: null }, 'page');
    expect(element.querySelector('.brand')?.textContent).toBe('KeelDNS');
    expect(element.querySelector('.sign')).toBeNull();
    expect(element.querySelector('img')).toBeNull();
  });
});
