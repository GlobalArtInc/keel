import { completeParams, type TokenScope } from './runner';

const LINK = { id: '$id', cluster: '$screen.params.cluster?' };

function scope(screen: Record<string, unknown>): TokenScope {
  return { row: { id: 'z1' }, key: 'id', screen };
}

describe('an optional parameter of the screen in a link', () => {
  it('is passed when the screen has it', () => {
    expect(completeParams(LINK, scope({ cluster: 'c1' }))).toEqual({ id: 'z1', cluster: 'c1' });
  });

  it.each([{}, { cluster: null }, { cluster: '' }])(
    'is left out of %j and the link stays',
    (screen) => {
      expect(completeParams(LINK, scope(screen))).toEqual({ id: 'z1' });
    },
  );

  it('excuses neither a parameter without the mark nor a blank field of the row', () => {
    const required = { ...LINK, zone: '$screen.params.zone' };

    expect(completeParams(required, scope({ cluster: 'c1' }))).toBeNull();
    expect(completeParams({ ...LINK, id: '$node' }, scope({ cluster: 'c1' }))).toBeNull();
  });
});
