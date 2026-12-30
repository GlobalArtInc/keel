import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  NgZone,
  afterNextRender,
  afterRenderEffect,
  computed,
  effect,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { saveFile } from '@globalart/keel/forms';
import {
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxDatetimeFieldComponent,
  PhxIconButtonComponent,
  PhxSearchbarComponent,
  PhxSelectComponent,
  PhxSwitcherComponent,
  type PhxSelectOption,
  type PhxSwitcherOption,
} from '@globalart/phoenix-ui';
import type { Observable, Subscription } from 'rxjs';
import {
  KEEL_LOG_LIMIT,
  KEEL_LOG_LINE_LIMIT,
  entryOf,
  indexAt,
  indexOfSeq,
  passes,
  type LogEntry,
} from './buffer';
import type {
  KeelLogFilter,
  KeelLogLine,
  KeelLogPeriod,
  KeelLogPeriodKind,
  KeelLogState,
} from './log.types';
import {
  LOG_CUT_KEY,
  LOG_FOUND_KEY,
  LOG_FOUND_ONE_KEY,
  LOG_KEYS,
  LOG_LIMIT_KEY,
  LOG_WAITING_KEY,
} from './messages';

interface Part {
  text: string;
  match: boolean;
}

interface Row {
  entry: LogEntry;
  time: string;
  parts: Part[];
  color: number;
}

interface Anchor {
  seq: number;
  delta: number;
}

const ROW_ESTIMATE = 22;
const OVERSCAN = 12;
const ANNOUNCE_INTERVAL = 1000;
const SOURCE_COLORS = 6;
const PERIODS: readonly KeelLogPeriodKind[] = ['tail', 'quarter', 'hour', 'day', 'custom'];
const FILTERS: readonly KeelLogFilter[] = ['all', 'warn', 'error'];

@Component({
  selector: 'keel-log',
  imports: [
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxDatetimeFieldComponent,
    PhxIconButtonComponent,
    PhxSearchbarComponent,
    PhxSelectComponent,
    PhxSwitcherComponent,
  ],
  templateUrl: './log.component.html',
  styleUrl: './log.component.css',
  host: {
    '[attr.data-state]': 'phase()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelLogComponent {
  readonly lines = input.required<Observable<KeelLogLine | readonly KeelLogLine[]>>();
  readonly state = input<KeelLogState>('live');
  readonly initialPeriod = input<KeelLogPeriod>({ kind: 'tail' });
  readonly label = input<string | null>(null);
  readonly fileName = input('log.txt');
  readonly height = input(480);
  readonly levels = input<readonly KeelLogFilter[]>(FILTERS);

  readonly period = output<KeelLogPeriod>();
  readonly retry = output<void>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  protected readonly locale = computed(() => this.dates.locale());
  private readonly zoneRef = inject(NgZone);
  private readonly document = inject(DOCUMENT);

  private readonly viewport = viewChild.required<ElementRef<HTMLElement>>('viewport');

  private queue: LogEntry[] = [];
  private queueDropped = 0;
  private frame: number | null = null;
  private seq = 0;
  private lastTop = 0;
  private announcement = '';
  private announceTimer: ReturnType<typeof setTimeout> | null = null;
  private announcedAt = 0;
  private readonly heights = new Map<number, number>();
  private readonly colors = new Map<string, number>();

  private readonly held = signal<readonly LogEntry[]>([]);
  private readonly frozen = signal<readonly LogEntry[] | null>(null);
  private readonly anchor = signal<Anchor>({ seq: 0, delta: 0 });
  private readonly measured = signal(0);
  private readonly failed = signal(false);
  private readonly completed = signal(false);

  protected readonly dropped = signal(0);
  protected readonly hasSources = signal(false);
  protected readonly following = signal(true);
  protected readonly query = signal('');
  protected readonly onlyMatching = signal(false);
  protected readonly filter = signal<KeelLogFilter>('all');
  protected readonly wrap = signal(true);
  protected readonly showTime = signal(true);
  protected readonly current = signal<number | null>(null);
  protected readonly notice = signal<'copied' | 'failed' | null>(null);
  protected readonly periodKind = linkedSignal(() => this.initialPeriod().kind);
  protected readonly from = linkedSignal(() => {
    const period = this.initialPeriod();
    return period.kind === 'custom' ? period.from : null;
  });
  protected readonly to = linkedSignal(() => {
    const period = this.initialPeriod();
    return period.kind === 'custom' ? period.to : null;
  });
  protected readonly announced = signal('');
  protected readonly rangeError = signal<'start' | 'order' | null>(null);

  protected readonly paused = computed(() => this.frozen() !== null);
  protected readonly phase = computed<KeelLogState>(() => {
    const state = this.state();
    if (this.failed() && state !== 'waiting') {
      return 'broken';
    }
    return this.completed() && state === 'live' ? 'ended' : state;
  });
  protected readonly pausable = computed(() => this.phase() === 'live' || this.waiting() > 0);
  protected readonly retryable = computed(
    () => this.phase() === 'broken' || this.phase() === 'waiting',
  );

  private readonly shown = computed(() => this.frozen() ?? this.held());
  private readonly pattern = computed(() => {
    const query = this.query();
    return query === '' ? null : new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'iu');
  });
  private readonly filtered = computed(() => {
    const filter = this.filter();
    const pattern = this.onlyMatching() ? this.pattern() : null;
    const entries = this.shown();
    if (filter === 'all' && pattern === null) {
      return entries;
    }
    return entries.filter(
      (entry) => passes(entry, filter) && (pattern === null || pattern.test(entry.text)),
    );
  });
  protected readonly matches = computed(() => {
    const pattern = this.pattern();
    return pattern === null ? [] : this.filtered().filter((entry) => pattern.test(entry.text));
  });
  protected readonly hasLevels = computed(() => this.held().some((entry) => entry.level !== null));
  protected readonly hasTimes = computed(() => this.held().some((entry) => entry.at !== null));
  protected readonly hasDates = computed(() => {
    const entries = this.held();
    const first = entries.find((entry) => entry.at !== null)?.at;
    let last: Date | null = null;
    for (let index = entries.length - 1; index >= 0 && last === null; index -= 1) {
      last = entries[index].at;
    }
    return !!first && !!last && this.dates.dayFilter(first) !== this.dates.dayFilter(last);
  });
  protected readonly waiting = computed(() => {
    const frozen = this.frozen();
    if (frozen === null) {
      return 0;
    }
    const last = frozen.at(-1)?.seq ?? 0;
    return (this.held().at(-1)?.seq ?? last) - last;
  });
  protected readonly isEmpty = computed(
    () =>
      this.filtered().length === 0 &&
      (this.held().length > 0 || this.phase() !== 'live' || this.paused()),
  );

  private readonly offsets = computed(() => {
    this.measured();
    const entries = this.filtered();
    const offsets = new Float64Array(entries.length + 1);
    for (let index = 0; index < entries.length; index += 1) {
      offsets[index + 1] = offsets[index] + (this.heights.get(entries[index].seq) ?? ROW_ESTIMATE);
    }
    return offsets;
  });

  protected readonly window = computed(() => {
    const entries = this.filtered();
    const offsets = this.offsets();
    const total = offsets[entries.length];
    const height = this.height();
    let top = Math.max(0, total - height);
    if (!this.following()) {
      const anchor = this.anchor();
      top = Math.max(0, offsets[indexOfSeq(entries, anchor.seq)] + anchor.delta);
    }
    const start = Math.max(0, indexAt(offsets, top) - OVERSCAN);
    const end = Math.min(entries.length, indexAt(offsets, top + height) + OVERSCAN + 1);
    return { start, end, before: offsets[start], after: total - offsets[end] };
  });

  private readonly clock = computed(() => {
    const options: Intl.DateTimeFormatOptions = {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hourCycle: 'h23',
    };
    const zone = this.dates.zone();
    try {
      return new Intl.DateTimeFormat('en-GB', { ...options, timeZone: zone });
    } catch {
      return new Intl.DateTimeFormat('en-GB', { ...options, timeZone: 'UTC' });
    }
  });

  protected readonly rows = computed<Row[]>(() => {
    const { start, end } = this.window();
    const pattern = this.pattern();
    return this.filtered()
      .slice(start, end)
      .map((entry) => ({
        entry,
        time: this.timeText(entry),
        parts: partsOf(entry.text, pattern),
        color: entry.source === null ? 0 : (this.colors.get(entry.source) ?? 0),
      }));
  });

  protected readonly columns = computed(() => {
    if (this.wrap()) {
      return null;
    }
    let longest = 0;
    for (const entry of this.filtered()) {
      longest = Math.max(longest, entry.text.length);
    }
    return `${longest + 32}ch`;
  });

  protected readonly zone = computed(() => this.dates.zone());
  protected readonly text = computed(() => ({
    label: this.label() ?? this.i18n.t(LOG_KEYS.label),
    search: this.i18n.t(LOG_KEYS.search),
    only: this.i18n.t(LOG_KEYS.only),
    previous: this.i18n.t(LOG_KEYS.previous),
    next: this.i18n.t(LOG_KEYS.next),
    pause: this.i18n.t(this.paused() ? LOG_KEYS.resume : LOG_KEYS.pause),
    retry: this.i18n.t(LOG_KEYS.retry),
    end: this.i18n.t(LOG_KEYS.end),
    download: this.i18n.t(LOG_KEYS.download),
    copy: this.i18n.t(LOG_KEYS.copy),
    wrap: this.i18n.t(LOG_KEYS.wrap),
    time: this.i18n.t(LOG_KEYS.time),
    newLines: this.i18n.t(LOG_KEYS.newLines),
    periodLabel: this.i18n.t(LOG_KEYS.periodLabel),
    from: this.i18n.t(LOG_KEYS.from),
    to: this.i18n.t(LOG_KEYS.to),
    show: this.i18n.t(LOG_KEYS.show),
    levelLabel: this.i18n.t(LOG_KEYS.levelLabel),
    cut: this.i18n.t(LOG_CUT_KEY, { limit: KEEL_LOG_LINE_LIMIT }),
  }));
  protected readonly periods = computed<PhxSelectOption<KeelLogPeriodKind>[]>(() =>
    PERIODS.map((value) => ({ value, label: this.i18n.t(`keel.log.period.${value}`) })),
  );
  protected readonly filters = computed<PhxSwitcherOption<KeelLogFilter>[]>(() =>
    this.levels().map((value) => ({ value, label: this.i18n.t(`keel.log.level.${value}`) })),
  );
  protected readonly stateText = computed(() =>
    this.i18n.t(
      `keel.log.state.${this.phase() === 'live' && this.paused() ? 'paused' : this.phase()}`,
    ),
  );
  protected readonly foundText = computed(() => {
    const count = this.matches().length;
    return this.i18n.t(count === 1 ? LOG_FOUND_ONE_KEY : LOG_FOUND_KEY, { count });
  });
  protected readonly waitingText = computed(() =>
    this.i18n.t(LOG_WAITING_KEY, { count: this.waiting() }),
  );
  protected readonly limitText = computed(() =>
    this.i18n.t(LOG_LIMIT_KEY, { limit: KEEL_LOG_LIMIT, count: this.dropped() }),
  );
  protected readonly emptyText = computed(() =>
    this.i18n.t(this.held().length > 0 ? LOG_KEYS.unmatched : LOG_KEYS.none),
  );
  protected readonly noticeText = computed(() => {
    const notice = this.notice();
    if (notice === null) {
      return '';
    }
    return this.i18n.t(notice === 'copied' ? LOG_KEYS.copied : LOG_KEYS.copyFailed);
  });
  protected readonly rangeErrorText = computed(() => {
    const error = this.rangeError();
    if (error === null) {
      return '';
    }
    return this.i18n.t(error === 'start' ? LOG_KEYS.periodStart : LOG_KEYS.periodOrder);
  });

  constructor() {
    effect((onCleanup) => {
      const source = this.lines();
      let subscription: Subscription | undefined;
      untracked(() => {
        this.reset();
        this.zoneRef.runOutsideAngular(() => {
          subscription = source.subscribe({
            next: (item) => this.enqueue(item),
            error: () => this.zoneRef.run(() => this.finish(this.failed)),
            complete: () => this.zoneRef.run(() => this.finish(this.completed)),
          });
        });
      });
      onCleanup(() => subscription?.unsubscribe());
    });

    effect(() => {
      const text = this.query() === '' ? '' : this.foundText();
      untracked(() => this.announce(text));
    });

    afterRenderEffect(() => {
      this.rows();
      this.following();
      untracked(() => this.settle());
    });

    const destroyRef = inject(DestroyRef);
    let resize: ResizeObserver | undefined;
    afterNextRender(() => {
      let width = 0;
      resize = new ResizeObserver(([entry]) => {
        const next = entry.contentRect.width;
        if (next !== width) {
          width = next;
          this.zoneRef.run(() => this.remeasure());
        }
      });
      resize.observe(this.viewport().nativeElement);
    });
    destroyRef.onDestroy(() => {
      resize?.disconnect();
      this.cancelFrame();
      if (this.announceTimer !== null) {
        clearTimeout(this.announceTimer);
      }
    });
  }

  protected togglePause(): void {
    if (this.paused()) {
      this.frozen.set(null);
      this.following.set(true);
    } else {
      this.frozen.set(this.held());
    }
  }

  protected toEnd(): void {
    this.following.set(true);
    this.settle();
  }

  protected setQuery(query: string): void {
    this.query.set(query);
    this.current.set(null);
  }

  protected toggleWrap(): void {
    this.wrap.update((wrap) => !wrap);
    this.remeasure();
  }

  protected toggleTime(): void {
    this.showTime.update((show) => !show);
    this.remeasure();
  }

  protected step(direction: 1 | -1): void {
    const matches = this.matches();
    if (matches.length === 0) {
      return;
    }
    const current = this.current();
    let index = direction === 1 ? 0 : matches.length - 1;
    if (current !== null) {
      const at = indexOfSeq(matches, current);
      const found = matches[at]?.seq === current;
      index = at + (direction === -1 ? -1 : found ? 1 : 0);
      index = (index + matches.length) % matches.length;
    }
    const seq = matches[index].seq;
    this.current.set(seq);
    this.anchor.set({ seq, delta: -this.height() / 3 });
    this.following.set(false);
  }

  protected onSearchKey(event: Event): void {
    event.preventDefault();
    this.step((event as KeyboardEvent).shiftKey ? -1 : 1);
  }

  protected onScroll(): void {
    const element = this.viewport().nativeElement;
    const top = element.scrollTop;
    if (Math.abs(top - this.lastTop) < 1) {
      return;
    }
    this.lastTop = top;
    if (element.scrollHeight - top - element.clientHeight <= 2) {
      this.following.set(true);
      return;
    }
    const offsets = this.offsets();
    const entries = this.filtered();
    const index = indexAt(offsets, top);
    this.anchor.set({ seq: entries[index]?.seq ?? 0, delta: top - offsets[index] });
    this.following.set(false);
  }

  protected choosePeriod(value: unknown): void {
    const kind = PERIODS.find((candidate) => candidate === value);
    if (kind === undefined) {
      return;
    }
    this.periodKind.set(kind);
    this.rangeError.set(null);
    if (kind !== 'custom') {
      this.period.emit({ kind });
    }
  }

  protected showRange(event: Event): void {
    event.preventDefault();
    const from = this.from();
    const to = this.to();
    if (!from) {
      this.rangeError.set('start');
      return;
    }
    if (to !== null && !(Date.parse(to) > Date.parse(from))) {
      this.rangeError.set('order');
      return;
    }
    this.rangeError.set(null);
    this.period.emit({ kind: 'custom', from, to });
  }

  protected download(): void {
    const blob = new Blob([this.export()], { type: 'text/plain' });
    saveFile({ blob, filename: this.fileName() }, this.document);
  }

  protected async copy(): Promise<void> {
    try {
      await navigator.clipboard.writeText(this.export());
      this.notice.set('copied');
    } catch {
      this.notice.set('failed');
    }
  }

  private export(): string {
    const time = this.showTime();
    return this.filtered()
      .map((entry) =>
        [
          time ? (entry.at?.toISOString() ?? '') : '',
          entry.source ?? '',
          entry.level?.toUpperCase() ?? '',
          entry.cut ? `${entry.text} … ${this.text().cut}` : entry.text,
        ]
          .filter((part) => part !== '')
          .join(' '),
      )
      .map((line) => `${line}\n`)
      .join('');
  }

  private announce(text: string): void {
    this.announcement = text;
    if (this.announceTimer !== null || text === this.announced()) {
      return;
    }
    const wait = Math.max(0, this.announcedAt + ANNOUNCE_INTERVAL - Date.now());
    this.announceTimer = setTimeout(() => {
      this.announceTimer = null;
      this.announcedAt = Date.now();
      this.announced.set(this.announcement);
    }, wait);
  }

  private timeText(entry: LogEntry): string {
    if (entry.at === null) {
      return '';
    }
    const time = this.clock().format(entry.at);
    if (!this.hasDates()) {
      return time;
    }
    return `${this.dates.format(entry.at, { month: 'short', day: '2-digit' })} ${time}`;
  }

  private enqueue(item: KeelLogLine | readonly KeelLogLine[]): void {
    const lines = Array.isArray(item) ? item : [item as KeelLogLine];
    for (const line of lines) {
      this.seq += 1;
      this.queue.push(entryOf(line, this.seq));
    }
    if (this.queue.length >= KEEL_LOG_LIMIT * 2) {
      this.queueDropped += this.queue.length - KEEL_LOG_LIMIT;
      this.queue = this.queue.slice(-KEEL_LOG_LIMIT);
    }
    this.frame ??= requestAnimationFrame(() => this.zoneRef.run(() => this.flush()));
  }

  private flush(): void {
    this.cancelFrame();
    if (this.queue.length === 0) {
      return;
    }
    const batch = this.queue;
    this.queue = [];
    for (const entry of batch) {
      if (entry.source !== null && !this.colors.has(entry.source)) {
        this.colors.set(entry.source, this.colors.size % SOURCE_COLORS);
        this.hasSources.set(true);
      }
    }
    const all = this.held().concat(batch);
    const excess = Math.max(0, all.length - KEEL_LOG_LIMIT);
    this.dropped.update((count) => count + excess + this.queueDropped);
    this.queueDropped = 0;
    const next = excess > 0 ? all.slice(excess) : all;
    this.held.set(next);
    if (this.heights.size > KEEL_LOG_LIMIT * 2) {
      this.prune(this.frozen()?.[0]?.seq ?? next[0].seq);
    }
  }

  private finish(flag: typeof this.failed): void {
    this.flush();
    flag.set(true);
  }

  private prune(oldest: number): void {
    for (const seq of this.heights.keys()) {
      if (seq < oldest) {
        this.heights.delete(seq);
      }
    }
  }

  private reset(): void {
    this.cancelFrame();
    this.queue = [];
    this.queueDropped = 0;
    this.heights.clear();
    this.colors.clear();
    this.held.set([]);
    this.frozen.set(null);
    this.dropped.set(0);
    this.hasSources.set(false);
    this.following.set(true);
    this.current.set(null);
    this.failed.set(false);
    this.completed.set(false);
    this.notice.set(null);
  }

  private cancelFrame(): void {
    if (this.frame !== null) {
      cancelAnimationFrame(this.frame);
      this.frame = null;
    }
  }

  private remeasure(): void {
    this.heights.clear();
    this.measured.update((count) => count + 1);
  }

  private settle(): void {
    const element = this.viewport().nativeElement;
    let changed = false;
    for (const row of Array.from(element.querySelectorAll<HTMLElement>('[data-seq]'))) {
      const seq = Number(row.dataset['seq']);
      const height = row.offsetHeight;
      if (height > 0 && this.heights.get(seq) !== height) {
        this.heights.set(seq, height);
        changed = true;
      }
    }
    if (changed) {
      this.measured.update((count) => count + 1);
    }
    if (this.following()) {
      element.scrollTop = element.scrollHeight;
    } else {
      const anchor = this.anchor();
      const offsets = this.offsets();
      const target = offsets[indexOfSeq(this.filtered(), anchor.seq)] + anchor.delta;
      if (Math.abs(element.scrollTop - target) >= 1) {
        element.scrollTop = target;
      }
    }
    this.lastTop = element.scrollTop;
  }
}

function partsOf(text: string, pattern: RegExp | null): Part[] {
  if (pattern === null) {
    return [{ text, match: false }];
  }
  const parts: Part[] = [];
  let from = 0;
  for (const found of text.matchAll(new RegExp(pattern.source, 'giu'))) {
    if (found.index > from) {
      parts.push({ text: text.slice(from, found.index), match: false });
    }
    parts.push({ text: found[0], match: true });
    from = found.index + found[0].length;
  }
  if (from < text.length) {
    parts.push({ text: text.slice(from), match: false });
  }
  return parts;
}
