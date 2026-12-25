import { ComponentFixture, TestBed } from '@angular/core/testing';
import { KeelI18n } from '@globalart/keel/client';
import { format, lookup } from '@globalart/keel/meta';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import en from '../../../../../crates/kernel/i18n/en.json';
import { KEEL_DIFF_SIZE_LIMIT, compare } from './diff';
import { KeelDiffComponent } from './diff.component';
import { highlightYaml } from './highlight';
import { KEEL_DIFF_VERSION } from './public-api';
import { version } from '../../package.json';

const numbered = (count: number, prefix = 'key'): string[] =>
  Array.from({ length: count }, (_, index) => `${prefix}${index + 1}: value`);

const shape = (before: string, after: string): string[] =>
  compare(before, after).lines.map((line) => `${line.kind} ${line.line ?? '-'} ${line.text}`);

describe('the line diff', () => {
  it('carries the version of the package', () => {
    expect(KEEL_DIFF_VERSION).toBe(version);
  });

  it('lists removals before additions and numbers the lines of the new text', () => {
    expect(shape('a\nb\nc\nd\n', 'a\nB\nC\nd\ne\n')).toEqual([
      'same 1 a',
      'del - b',
      'del - c',
      'add 2 B',
      'add 3 C',
      'same 4 d',
      'add 5 e',
    ]);
  });

  it('treats an empty side as wholly added or removed', () => {
    expect(shape('', 'a')).toEqual(['add 1 a']);
    expect(shape('a', '')).toEqual(['del - a']);
    expect(compare('a\n', 'a').changed).toBe(false);
  });

  it('compares a file of 256 KiB in few steps and rebuilds both sides', () => {
    const before = numbered(14_000);
    const after = [...before];
    for (let index = 0; index < after.length; index += 70) {
      after[index] = `changed${index}: 1`;
    }
    const [left, right] = [before.join('\n'), after.join('\n')];
    expect(right.length).toBeLessThanOrEqual(KEEL_DIFF_SIZE_LIMIT);
    expect(right.length).toBeGreaterThan(200 * 1024);

    const result = compare(left, right);

    expect(result.status).toBe('compared');
    const side = (dropped: string): string =>
      result.lines
        .filter((line) => line.kind !== dropped)
        .map((line) => line.text)
        .join('\n');
    expect(side('add')).toBe(left);
    expect(side('del')).toBe(right);
    expect(result.visited).toBeLessThan(200_000);
  });

  it('tells a change of line endings from no change at all', () => {
    expect(compare('a\r\nb\r\n', 'a\nb\n')).toMatchObject({ changed: false, endings: true });
    expect(compare('a\n', 'a')).toMatchObject({ changed: false, endings: true });
    expect(compare('a\n', 'a\n')).toMatchObject({ changed: false, endings: false });
  });

  it('gives up on a file over the limit or on two unrelated files and shows the new one', () => {
    const large = compare('a', 'x'.repeat(KEEL_DIFF_SIZE_LIMIT + 1));
    const unrelated = compare(numbered(4000, 'old').join('\n'), numbered(4000, 'new').join('\n'));

    expect(large.status).toBe('too-large');
    expect(unrelated.status).toBe('too-different');
    expect(unrelated.lines).toHaveLength(4000);
    expect(unrelated.lines.every((line) => line.kind === 'same')).toBe(true);
  });

  it('colours keys, values and comments of YAML', () => {
    const kinds = (line: string): string[] =>
      highlightYaml(line)
        .filter((token) => token.kind !== 'plain')
        .map((token) => `${token.kind}:${token.text}`);

    expect(kinds('  image: nginx:1.29 # pinned')).toEqual([
      'key:image',
      'value:nginx:1.29',
      'comment:# pinned',
    ]);
    expect(kinds('  - ./a.conf:/etc/a.conf:ro')).toEqual(['value:./a.conf:/etc/a.conf:ro']);
    expect(kinds('  - name: "a # b"')).toEqual(['key:name', 'value:"a # b"']);
    expect(kinds("note: it's # fine")).toEqual(['key:note', "value:it's", 'comment:# fine']);
    expect(
      highlightYaml('  - a: b')
        .map((token) => token.text)
        .join(''),
    ).toBe('  - a: b');
  });
});

describe('keel-diff', () => {
  let fixture: ComponentFixture<KeelDiffComponent>;
  let element: HTMLElement;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        {
          provide: KeelI18n,
          useValue: {
            t: (key: string, params?: Record<string, unknown>) =>
              format(lookup(en, key) ?? key, params),
          },
        },
      ],
    });
    fixture = TestBed.createComponent(KeelDiffComponent);
    element = fixture.nativeElement;
    const before = numbered(40);
    const after = [...before];
    after[19] = 'key20: other';
    fixture.componentRef.setInput('before', before.join('\n'));
    fixture.componentRef.setInput('after', after.join('\n'));
    fixture.detectChanges();
  });

  const numbers = (): string[] =>
    Array.from(element.querySelectorAll('.num'), (cell) => cell.textContent?.trim() ?? '');

  it('shows three lines around a change and says how many it hid', () => {
    expect(element.querySelectorAll('.row')).toHaveLength(41);

    fixture.componentRef.setInput('mode', 'changes');
    fixture.detectChanges();

    expect(numbers()).toEqual(['', '17', '18', '19', '', '20', '21', '22', '23', '']);
    expect(element.querySelector('.row_skip .text')?.textContent).toBe(
      'Unchanged lines hidden: 16',
    );
  });

  it('keeps a marked line in sight and names it for a screen reader', () => {
    fixture.componentRef.setInput('mode', 'changes');
    fixture.componentRef.setInput('marks', [{ line: 2, tone: 'danger', text: 'No build' }]);
    fixture.detectChanges();

    const marked = element.querySelector<HTMLElement>('[data-tone="danger"]');
    expect(marked?.dataset['line']).toBe('2');
    expect(marked?.querySelector('.sr-only')?.textContent).toBe('No build');
  });

  it('says that only the line endings changed', () => {
    fixture.componentRef.setInput('before', 'a\r\nb\r\n');
    fixture.componentRef.setInput('after', 'a\nb\n');
    fixture.detectChanges();

    expect(element.querySelector('.note')?.textContent).toBe('Only the line endings changed');
  });

  it('draws five thousand lines at a time and moves to a revealed line past them', () => {
    const file = numbered(6000).join('\n');
    fixture.componentRef.setInput('before', file);
    fixture.componentRef.setInput('after', file);
    fixture.detectChanges();
    const limit = (): string => element.querySelector('[data-limit]')?.textContent ?? '';

    expect(element.querySelectorAll('.row')).toHaveLength(5000);
    expect(limit()).toBe('Showing the first 5000 lines of 6000');
    expect(fixture.componentInstance.reveal(5500)).toBe(true);
    expect(document.activeElement?.getAttribute('data-line')).toBe('5500');
    expect(element.querySelectorAll('.row')).toHaveLength(5000);
    expect(limit()).toBe('Showing lines 1001–6000 of 6000');
    expect(fixture.componentInstance.reveal(6001)).toBe(false);
  });

  it('opens only the changes when one is past the limit and counts what is not shown', () => {
    const before = numbered(6000);
    const after = [...before];
    after[5499] = 'key5500: other';
    fixture.componentRef.setInput('before', before.join('\n'));
    fixture.componentRef.setInput('after', after.join('\n'));
    fixture.detectChanges();
    fixture.detectChanges();
    const note = (): string => element.querySelector('[data-hidden]')?.textContent ?? '';

    expect(fixture.componentInstance.mode()).toBe('changes');
    expect(element.querySelector('[data-line="5500"]')).not.toBeNull();
    expect(note()).toBe('Changed lines past the first 5000: 2, so only the changes are shown');

    fixture.componentInstance.mode.set('whole');
    fixture.detectChanges();
    expect(note()).toBe('Changed lines not shown: 2');
  });

  it('reveals a hidden line by opening the whole file', () => {
    fixture.componentRef.setInput('mode', 'changes');
    fixture.detectChanges();

    expect(fixture.componentInstance.reveal(2)).toBe(true);
    expect(fixture.componentInstance.mode()).toBe('whole');
    expect(document.activeElement?.getAttribute('data-line')).toBe('2');
    expect(element.querySelector('.row_revealed')?.getAttribute('data-line')).toBe('2');
    expect(fixture.componentInstance.reveal(99)).toBe(false);
  });
});
