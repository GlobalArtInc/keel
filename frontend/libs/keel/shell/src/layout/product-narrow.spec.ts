import { TestBed } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Envelope } from '@globalart/keel/meta';
import { KeelMockClient, okEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { NEVER, of, type Observable } from 'rxjs';
import { NARROW_ALL, narrowItems, parseNarrow } from './product-narrow';
import { KeelProductNarrowComponent } from './product-narrow.component';

const KNOWN = {
  choices: [
    { value: 'data', label: 'data' },
    { value: 'shop', label: 'shop', hint: '38 pods' },
    { value: 'Not_A_Name', label: 'Not_A_Name' },
  ],
  complete: true,
};

describe('a narrowing choice', () => {
  it('reads only names from what an address or a memory holds, each once and fifty at most', () => {
    expect(parseNarrow('shop,data,,shop,UP,a b,-x,x-')).toBe('shop,data');
    expect(parseNarrow(NARROW_ALL)).toBe(NARROW_ALL);
    expect(parseNarrow(`${'a'.repeat(63)},${'b'.repeat(64)}`)).toBe('a'.repeat(63));
    for (const raw of ['', 'A', ['shop'], null, undefined, 7]) {
      expect(parseNarrow(raw)).toBeNull();
    }
    const many = Array.from({ length: 60 }, (_, index) => `ns-${index}`).join(',');
    expect(parseNarrow(many)?.split(',')).toHaveLength(50);
  });

  it('puts the chosen first and marks a name that a complete list has not', () => {
    const items = narrowItems(KNOWN, KNOWN, ['gone', 'shop'], '');
    expect(items.map((item) => [item.value, item.gone])).toEqual([
      ['gone', true],
      ['shop', false],
      ['data', false],
    ]);
    expect(narrowItems(KNOWN, KNOWN, ['gone'], 'sho').map((item) => item.value)).toEqual(['shop']);
    const partial = { ...KNOWN, complete: false };
    expect(narrowItems(partial, partial, ['gone'], '')[0]?.gone).toBe(false);
  });
});

describe('the panel of a narrowing choice', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('says "Loading" under an empty list only, and keeps the loader in the search otherwise', async () => {
    const client = new KeelMockClient({
      catalogue: {
        lang: 'en',
        messages: { keel: { shell: { menu: { narrow_loading: 'Loading' } } } },
      },
    });
    let pages = 0;
    jest.spyOn(client, 'call').mockImplementation(<T>(_func: string, params?: unknown) => {
      if ((params as Record<string, unknown>)['search'] !== undefined) {
        return NEVER;
      }
      pages += 1;
      const name = `ns-${pages}`;
      const page = okEnvelope({ data: [{ value: name, label: name }], more: true });
      return of(page) as unknown as Observable<Envelope<T>>;
    });
    TestBed.configureTestingModule({
      imports: [KeelProductNarrowComponent],
      providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
    });
    await TestBed.inject(KeelI18n).load('en');
    const fixture = TestBed.createComponent(KeelProductNarrowComponent);
    fixture.componentRef.setInput('view', {
      label: 'Namespaces',
      func: 'kube.namespace.options',
      scopeParam: 'cluster',
      scopeValue: 'c1',
      value: '',
      dimmed: false,
    });
    fixture.detectChanges();
    const popup = <E extends Element>(selector: string): E | null =>
      document.querySelector<E>(`.cdk-overlay-container ${selector}`);
    const below = (): string[] =>
      [...document.querySelectorAll('.cdk-overlay-container .note')].map(
        (note) => note.textContent?.trim() ?? '',
      );
    const type = (value: string): void => {
      const input = popup<HTMLInputElement>('.search input');
      if (input === null) {
        throw new Error('no search field');
      }
      input.value = value;
      input.dispatchEvent(new Event('input'));
      fixture.detectChanges();
    };

    (fixture.nativeElement as HTMLElement).querySelector<HTMLButtonElement>('.narrow')?.click();
    fixture.detectChanges();
    expect(below()).toEqual(['Loading']);
    expect(popup('.search phx-loader')).toBeNull();

    await new Promise<void>((done) => setTimeout(done, 0));
    fixture.detectChanges();
    type('ns-1');
    expect(popup('.search phx-loader')).not.toBeNull();
    expect(below()).not.toContain('Loading');

    type('zzz');
    expect(popup('.search phx-loader')).toBeNull();
    expect(below()).toEqual(['Loading']);
  });
});
