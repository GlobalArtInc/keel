import { NARROW_ALL, narrowItems, parseNarrow } from './product-narrow';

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
