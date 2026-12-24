import type { Descriptor } from '@globalart/keel/meta';
import type { PhxColumn } from '@globalart/phoenix-ui';
import type { Row } from '../action/runner';
import { attachTags, compactColumnsOf, restOf, stagesOf, type CompactColumn } from './compact';
import { relativeText } from './relative';

function column(key: string, kind: CompactColumn['kind']): CompactColumn {
  return {
    key,
    label: key,
    kind,
    read: (row) => row[key],
    locale: 'en',
    format: {},
    full: {},
    tags: [],
  };
}

const SIGN_INS = [
  column('at', 'moment'),
  column('user', 'text'),
  column('ip', 'text'),
  column('result', 'status'),
];
const TASKS = [
  column('task', 'text'),
  column('started', 'moment'),
  column('finished', 'moment'),
  column('state', 'status'),
];

const STAGE = { dots: false, stack: false, short: false, dropped: [] as string[] };

describe('the way a compact list gives up room', () => {
  it('a status loses its word first, then a moment its precision, then the last column that is neither first nor a status leaves, one at a time', () => {
    const dotted = { ...STAGE, dots: true };
    const short = { ...dotted, short: true };
    expect(stagesOf(TASKS, false)).toEqual([
      STAGE,
      dotted,
      short,
      { ...short, dropped: ['finished'] },
      { ...short, dropped: ['finished', 'started'] },
    ]);
  });

  it('a list without a status goes straight to dropping columns, and the first column never leaves', () => {
    expect(stagesOf([column('a', 'text'), column('b', 'text')], false)).toEqual([
      STAGE,
      { ...STAGE, dropped: ['b'] },
    ]);
    expect(stagesOf([column('a', 'text')], false)).toEqual([STAGE]);
  });

  it('a first status column that is always a dot does not count as a word to lose', () => {
    const problems = [column('severity', 'status'), column('text', 'text'), column('at', 'moment')];
    const short = { ...STAGE, short: true };
    expect(stagesOf(problems, true)).toEqual([
      STAGE,
      short,
      { ...short, dropped: ['at'] },
      { ...short, dropped: ['at', 'text'] },
    ]);
  });

  it('a tag goes under the value it follows in the same step as the dots', () => {
    const seen = { ...column('seen', 'relative'), tags: [column('session', 'tag')] };
    expect(stagesOf([column('user', 'text'), seen], false)).toEqual([
      STAGE,
      { ...STAGE, stack: true },
      { ...STAGE, stack: true, dropped: ['seen'] },
    ]);
  });

  it('the first text column takes the rest and a list of no text takes the first column', () => {
    expect(restOf(SIGN_INS)).toBe('user');
    expect(restOf(TASKS)).toBe('task');
    expect(restOf([column('at', 'moment'), column('n', 'number')])).toBe('at');
    expect(restOf([])).toBeNull();
  });
});

describe('the columns of a compact list', () => {
  const descriptor = {
    name: 'auth.session.active',
    ui: {
      title: 't',
      columns: [
        { key: 'user', type: 'text' },
        { key: 'lastActivity', type: 'datetime', relative: true },
        { key: 'session', type: 'tag' },
        { key: 'at', type: 'datetime' },
      ],
    },
  } as unknown as Descriptor;
  const phx = (key: string, type: PhxColumn<Row>['type']): PhxColumn<Row> => ({
    key,
    label: key,
    type,
  });

  it('a tag column stands in the cell of the column before it, a relative moment is told as an age', () => {
    const made = compactColumnsOf(
      [phx('user', 'text'), phx('lastActivity', 'date'), phx('session', 'text')],
      descriptor,
      { messages: {}, zone: 'UTC', locale: 'en' },
    );
    expect(made.map((item) => [item.key, item.kind, item.tags.map((tag) => tag.key)])).toEqual([
      ['user', 'text', []],
      ['lastActivity', 'relative', ['session']],
    ]);
  });

  it('a datetime that is not relative stays a moment, and a tag with nothing before it stands alone', () => {
    const made = compactColumnsOf([phx('session', 'text'), phx('at', 'date')], descriptor, {
      messages: {},
      zone: 'UTC',
      locale: 'en',
    });
    expect(made.map((item) => [item.key, item.kind])).toEqual([
      ['session', 'tag'],
      ['at', 'moment'],
    ]);
    expect(attachTags([column('a', 'tag'), column('b', 'tag')]).map((item) => item.key)).toEqual([
      'a',
      'b',
    ]);
  });
});

describe('the age of a moment', () => {
  const now = Date.UTC(2026, 11, 24, 12, 0, 0);
  const ago = (seconds: number): string => relativeText(now, now - seconds * 1000, 'en');

  it('is now for a fresh moment and for one the clock puts in the future', () => {
    expect(ago(0)).toBe('now');
    expect(ago(30)).toBe('now');
    expect(relativeText(now, now + 90_000, 'en')).toBe('now');
  });

  it('counts whole minutes, hours and days down, never rounding up', () => {
    expect(ago(60)).toMatch(/^1\s?m/);
    expect(ago(4 * 3600 + 3599)).toMatch(/^4\s?h/);
    expect(ago(3 * 86400 + 80_000)).toMatch(/^3\s?d/);
  });

  it('follows the language of the page', () => {
    expect(relativeText(now, now - 4 * 3600 * 1000, 'ru')).toMatch(/4\s?ч/);
  });
});
