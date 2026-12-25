import { ComponentFixture, TestBed, fakeAsync, tick } from '@angular/core/testing';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import { format, lookup } from '@globalart/keel/meta';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import en from '../../../../../crates/kernel/i18n/en.json';
import { KEEL_LOG_LINE_LIMIT, entryOf } from './buffer';
import { KeelLogComponent } from './log.component';
import type { KeelLogLine, KeelLogPeriod } from './log.types';
import { KEEL_LOG_VERSION } from './public-api';
import { version } from '../../package.json';

const FRAME = 20;

describe('keel-log', () => {
  let source: Subject<KeelLogLine | readonly KeelLogLine[]>;
  let fixture: ComponentFixture<KeelLogComponent>;
  let element: HTMLElement;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        { provide: KeelBoot, useValue: { principal: () => null } },
        {
          provide: KeelI18n,
          useValue: {
            t: (key: string, params?: Record<string, unknown>) =>
              format(lookup(en, key) ?? key, params),
          },
        },
      ],
    });
    source = new Subject();
    fixture = TestBed.createComponent(KeelLogComponent);
    fixture.componentRef.setInput('lines', source);
    element = fixture.nativeElement;
    fixture.detectChanges();
  });

  const render = (): void => {
    tick(FRAME);
    fixture.detectChanges();
  };
  const rows = (): string[] =>
    Array.from(element.querySelectorAll('.row'), (row) =>
      (row.querySelector('.text')?.textContent ?? '').trim(),
    );
  const click = (action: string): void => {
    element.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)?.click();
    fixture.detectChanges();
  };
  const search = (query: string): void => {
    const input = element.querySelector<HTMLInputElement>('input[type="search"]');
    input!.value = query;
    input!.dispatchEvent(new Event('input'));
    tick(FRAME);
    fixture.detectChanges();
  };
  const textOf = (selector: string): string =>
    element.querySelector(selector)?.textContent?.trim() ?? '';

  it('carries the version of the package', () => {
    expect(KEEL_LOG_VERSION).toBe(version);
  });

  it('takes a burst in one frame and draws only a window of it', fakeAsync(() => {
    for (let index = 1; index <= 5000; index += 1) {
      source.next({ text: `line ${index}` });
    }
    fixture.detectChanges();
    expect(rows()).toHaveLength(0);

    render();

    expect(rows().at(-1)).toBe('line 5000');
    expect(rows().length).toBeLessThan(100);
  }));

  it('keeps the last ten thousand lines and says how many it dropped', fakeAsync(() => {
    source.next(Array.from({ length: 10_500 }, (_, index) => ({ text: `line ${index + 1}` })));
    render();

    expect(textOf('[data-limit]')).toBe(
      'Only the last 10000 lines are kept here. Older lines dropped: 500',
    );
  }));

  it('marks matches, counts them, steps through them and can show only them', fakeAsync(() => {
    source.next([{ text: 'GET /orders' }, { text: 'GET /health' }, { text: 'slow Orders query' }]);
    render();
    search('orders');

    expect(Array.from(element.querySelectorAll('mark'), (mark) => mark.textContent)).toEqual([
      'orders',
      'Orders',
    ]);
    expect(textOf('[data-found]')).toBe('Found: 2 lines');
    click('next');
    click('next');
    expect(textOf('.row_current .text')).toBe('slow Orders query');
    click('previous');
    expect(textOf('.row_current .text')).toBe('GET /orders');

    element.querySelector<HTMLInputElement>('phx-checkbox input')?.click();
    fixture.detectChanges();
    expect(rows()).toEqual(['GET /orders', 'slow Orders query']);
  }));

  it('holds the view while paused and catches up on resume', fakeAsync(() => {
    source.next({ text: 'first' });
    render();
    click('pause');
    source.next([{ text: 'second' }, { text: 'third' }]);
    render();

    expect(rows()).toEqual(['first']);
    expect(textOf('[data-waiting]')).toBe('New lines: 2');
    expect(textOf('.state')).toBe('Paused');

    click('pause');
    expect(rows()).toEqual(['first', 'second', 'third']);
  }));

  it('filters by level and labels the source of every line', fakeAsync(() => {
    source.next([
      { text: 'a', level: 'info', source: 'web' },
      { text: 'b', level: 'warn', source: 'db' },
      { text: 'c', level: 'error', source: 'web' },
    ]);
    render();

    const colors = Array.from(element.querySelectorAll<HTMLElement>('.source'), (cell) => [
      cell.textContent?.trim(),
      cell.dataset['color'],
    ]);
    expect(colors).toEqual([
      ['web', '0'],
      ['db', '1'],
      ['web', '0'],
    ]);
    const warnings = Array.from(element.querySelectorAll<HTMLButtonElement>('[role="radio"]')).find(
      (button) => button.textContent?.trim() === 'Warnings',
    );
    warnings?.click();
    fixture.detectChanges();
    expect(rows()).toEqual(['b', 'c']);
  }));

  it('tells an ended source from a broken one', fakeAsync(() => {
    source.next({ text: 'last words' });
    source.complete();
    render();
    expect(textOf('.state')).toBe('Ended');
    expect(rows()).toEqual(['last words']);

    const broken = new Subject<KeelLogLine>();
    fixture.componentRef.setInput('lines', broken);
    fixture.detectChanges();
    expect(rows()).toEqual([]);
    broken.error(new Error('gone'));
    render();
    expect(textOf('.state')).toBe('Connection lost');
  }));

  it('asks its host for a period and refuses a range that ends before it starts', () => {
    const asked: KeelLogPeriod[] = [];
    fixture.componentInstance.period.subscribe((period) => asked.push(period));
    const component = fixture.componentInstance as unknown as {
      choosePeriod(value: string): void;
      from: { set(value: string): void };
      to: { set(value: string): void };
    };
    component.choosePeriod('hour');
    component.choosePeriod('custom');
    fixture.detectChanges();
    const submit = (): void => {
      element.querySelector<HTMLButtonElement>('.range button[type="submit"]')?.click();
      fixture.detectChanges();
    };
    component.from.set('2026-12-25T12:00:00Z');
    component.to.set('2026-12-25T11:00:00Z');
    submit();
    expect(textOf('.range__error')).toBe('The end must be later than the start');
    component.to.set('2026-12-25T13:00:00Z');
    submit();

    expect(asked).toEqual([
      { kind: 'hour' },
      { kind: 'custom', from: '2026-12-25T12:00:00Z', to: '2026-12-25T13:00:00Z' },
    ]);
  });

  it('downloads what is shown, without the time once the time is hidden', async () => {
    const saved: Blob[] = [];
    URL.createObjectURL = (blob: Blob) => {
      saved.push(blob);
      return 'blob:log';
    };
    URL.revokeObjectURL = () => undefined;
    const followed = jest
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockImplementation(() => undefined);
    source.next([{ text: 'one', level: 'info', time: '2026-12-25T10:00:00Z' }, { text: 'two' }]);
    await new Promise((done) => setTimeout(done, FRAME * 2));
    fixture.detectChanges();
    const input = element.querySelector<HTMLInputElement>('input[type="search"]');
    input!.value = 'one';
    input!.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    element.querySelector<HTMLInputElement>('phx-checkbox input')?.click();
    click('download');
    click('time');
    click('download');

    const texts = await Promise.all(saved.map((blob) => blob.text()));
    expect(texts).toEqual(['2026-12-25T10:00:00.000Z INFO one\n', 'INFO one\n']);
    followed.mockRestore();
  });

  it('strips control sequences, keeps markup as text and cuts an endless line', () => {
    const escape = String.fromCharCode(27);
    const colored = entryOf({ text: `${escape}[31mred${escape}[0m\ttab${escape}]0;t\u0007` }, 1);
    const long = entryOf({ text: 'x'.repeat(KEEL_LOG_LINE_LIMIT + 1) }, 2);

    expect(colored.text).toBe('red\ttab');
    expect(long.text).toHaveLength(KEEL_LOG_LINE_LIMIT);
    expect(long.cut).toBe(true);
  });

  it('shows hostile markup as characters', fakeAsync(() => {
    source.next({ text: '<img src=x onerror=alert(1)>' });
    render();

    expect(element.querySelector('img')).toBeNull();
    expect(rows()).toEqual(['<img src=x onerror=alert(1)>']);
  }));
});
