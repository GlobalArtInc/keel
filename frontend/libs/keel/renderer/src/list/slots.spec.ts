import { withRowItems } from './slots';

describe('row items of a custom list view', () => {
  it('take the place of the action they name and stand before the others', () => {
    const run = () => {};
    const offered = [
      { id: 'edit', label: 'Edit' },
      { id: 'revoke', label: 'Revoke' },
    ];
    const items = [
      { id: 'revoke', label: 'Own revoke', run },
      { id: 'log', label: 'Log', run },
    ];

    expect(withRowItems(offered, items).map((action) => action.label)).toEqual([
      'Log',
      'Edit',
      'Own revoke',
    ]);
    expect(withRowItems(offered, [])).toEqual(offered);
  });
});
