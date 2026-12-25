import { noticeOf } from '@globalart/keel/forms';
import type { Descriptor } from '@globalart/keel/meta';

const ADOPT: Descriptor = {
  keel: 1,
  name: 'hosting.database.adopt',
  module: 'hosting_database',
  kind: 'form',
  mode: 'write',
  access: { level: 'admin' },
  params: { type: 'object' },
  result: {
    type: 'object',
    properties: {
      adopted: { type: 'array', items: { type: 'string' } },
      notices: { type: 'array', items: { type: 'string' }, 'x-ui': { notice: true } },
      report: { $ref: '#/$defs/Report' },
      later: {
        type: ['array', 'null'],
        items: { type: 'string' },
        'x-ui': { notice: true },
      },
    },
    $defs: {
      Report: {
        type: 'object',
        properties: {
          lines: { type: 'array', items: { type: 'string' }, 'x-ui': { notice: true } },
        },
      },
    },
  },
};

describe('a notice', () => {
  it('gathers the marked arrays of the result, through $ref and nested objects', () => {
    expect(
      noticeOf(ADOPT, {
        adopted: ['shop'],
        notices: ['a was not taken over'],
        report: { lines: ['b was not taken over'] },
        later: null,
      }),
    ).toEqual(['a was not taken over', 'b was not taken over']);
  });

  it('is empty for empty arrays, unmarked fields and an answer that is not an object', () => {
    expect(noticeOf(ADOPT, { adopted: ['shop'], notices: [], report: {} })).toEqual([]);
    expect(noticeOf(ADOPT, 'shop')).toEqual([]);
  });
});
