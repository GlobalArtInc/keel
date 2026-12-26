import { encodeAt, hasRowField, holdsRowParams, parseAt } from './address';

describe('the step in the address', () => {
  it('reads back what it wrote, repeated names as a list', () => {
    const target = { screen: 'demo.object.get', params: { id: 'a/b c', kind: ['x', 'y'] } };

    expect(parseAt(encodeAt(target))).toEqual(target);
    expect(encodeAt({ screen: 'demo.object.get', params: { b: 2, a: null } })).toBe(
      'demo.object.get?b=2',
    );
  });

  it('refuses a name that is not a function and the words of the address itself', () => {
    expect(parseAt('nonsense')).toBeNull();
    expect(parseAt('demo.object.get/..?id=1')).toBeNull();
    expect(parseAt('demo.object.get?selected=1')).toBeNull();
    expect(parseAt('demo.object.get?_at=demo.object.get')).toBeNull();
    expect(parseAt(['demo.object.get', 'demo.object.get'])).toBeNull();
  });

  it('refuses a step longer than the limit', () => {
    const lead = 'demo.object.get?id=';

    expect(parseAt(lead + 'a'.repeat(2048 - lead.length))).not.toBeNull();
    expect(parseAt(lead + 'a'.repeat(2049 - lead.length))).toBeNull();
  });

  it('knows which params come from the row and refuses them blank', () => {
    const detail = { screen: 'demo.object.get', params: { id: '$target', note: 'fixed' } };

    expect(hasRowField(detail, 'id')).toBe(true);
    expect(hasRowField({ screen: 'demo.object.get', params: { id: '$id' } }, 'id')).toBe(false);
    expect(holdsRowParams(detail, { screen: 'demo.object.get', params: { id: '' } })).toBe(false);
    expect(holdsRowParams(detail, { screen: 'demo.other.get', params: {} })).toBe(true);
  });
});
