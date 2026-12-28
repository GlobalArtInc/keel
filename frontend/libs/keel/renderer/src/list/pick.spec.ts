import { pickRows, type RowPickRequest } from './pick';

const SHOWN = ['a', 'b', 'c', 'd', 'e'];

function request(change: Partial<RowPickRequest<string>>): RowPickRequest<string> {
  return {
    key: 'c',
    shown: SHOWN,
    selection: new Set(),
    anchor: null,
    toggle: false,
    range: false,
    fixed: () => false,
    ...change,
  };
}

describe('a row picked by a click', () => {
  it('a plain click keeps that row alone', () => {
    expect(pickRows(request({ selection: new Set(['a', 'e']), anchor: 'a' }))).toEqual({
      selection: new Set(['c']),
      anchor: 'c',
    });
  });

  it('a click with Cmd or Ctrl adds the row or takes it away', () => {
    const added = pickRows(request({ selection: new Set(['a']), anchor: 'a', toggle: true }));
    expect(added).toEqual({ selection: new Set(['a', 'c']), anchor: 'c' });
    expect(pickRows(request({ ...added, toggle: true }))).toEqual({
      selection: new Set(['a']),
      anchor: 'c',
    });
  });

  it('a click with Shift takes the rows from the last picked one, in both directions', () => {
    expect(pickRows(request({ anchor: 'b', key: 'd', range: true }))).toEqual({
      selection: new Set(['b', 'c', 'd']),
      anchor: 'b',
    });
    expect(pickRows(request({ anchor: 'd', key: 'b', range: true }))).toEqual({
      selection: new Set(['b', 'c', 'd']),
      anchor: 'd',
    });
    expect(pickRows(request({ anchor: 'gone', range: true }))).toEqual({
      selection: new Set(['c']),
      anchor: 'c',
    });
  });

  it('a fixed row is not picked and stays out of a range', () => {
    const fixed = (key: string): boolean => key === 'c';
    const selection = new Set(['a']);
    expect(pickRows(request({ selection, anchor: 'a', fixed }))).toEqual({
      selection,
      anchor: 'a',
    });
    expect(pickRows(request({ anchor: 'b', key: 'd', range: true, fixed })).selection).toEqual(
      new Set(['b', 'd']),
    );
  });
});
