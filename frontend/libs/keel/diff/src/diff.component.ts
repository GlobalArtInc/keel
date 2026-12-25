import {
  ChangeDetectionStrategy,
  ChangeDetectorRef,
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  input,
  linkedSignal,
  model,
  untracked,
} from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { PhxSwitcherComponent, type PhxSwitcherOption } from '@globalart/phoenix-ui';
import { DIFF_CONTEXT, KEEL_DIFF_ROW_LIMIT, compare, type DiffKind, type DiffLine } from './diff';
import { highlightYaml, type Token } from './highlight';

export type KeelDiffMode = 'whole' | 'changes';

export type KeelDiffTone = 'danger' | 'warning' | 'info';

export interface KeelDiffMark {
  line: number;
  tone: KeelDiffTone;
  text: string;
}

interface PlainRow {
  id: string;
  kind: DiffKind;
  line: number | null;
  source: string;
  tone: KeelDiffTone | null;
  note: string | null;
}

interface CodeRow extends PlainRow {
  tokens: Token[];
}

interface SkipRow {
  id: string;
  kind: 'skip';
  count: number;
  text: string;
}

const SIGNS: Record<DiffKind, string> = { same: '', add: '+', del: '−' };
const TONES: readonly KeelDiffTone[] = ['info', 'warning', 'danger'];

@Component({
  selector: 'keel-diff',
  imports: [PhxSwitcherComponent],
  templateUrl: './diff.component.html',
  styleUrl: './diff.component.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelDiffComponent {
  readonly before = input.required<string>();
  readonly after = input.required<string>();
  readonly language = input('yaml');
  readonly marks = input<readonly KeelDiffMark[]>([]);
  readonly mode = model<KeelDiffMode>('whole');
  readonly switcher = input(true);
  readonly label = input<string | null>(null);

  private readonly i18n = inject(KeelI18n);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly changes = inject(ChangeDetectorRef);

  protected readonly result = computed(() => compare(this.before(), this.after()));
  protected readonly revealed = linkedSignal<unknown, number | null>({
    source: () => [this.after(), this.mode()],
    computation: () => null,
  });
  protected readonly partial = computed(
    () => this.mode() === 'changes' && this.result().status === 'compared',
  );

  private readonly beyond = computed(() => {
    const past = this.result().lines.slice(KEEL_DIFF_ROW_LIMIT);
    return past.filter((line) => line.kind !== 'same').length;
  });

  private readonly noted = computed(() => {
    const noted = new Map<number, KeelDiffMark>();
    for (const mark of this.marks()) {
      const held = noted.get(mark.line);
      noted.set(
        mark.line,
        held === undefined
          ? mark
          : {
              line: mark.line,
              tone: TONES.indexOf(mark.tone) > TONES.indexOf(held.tone) ? mark.tone : held.tone,
              text: `${held.text} ${mark.text}`,
            },
      );
    }
    return noted;
  });

  private readonly all = computed<PlainRow[]>(() => {
    const noted = this.noted();
    return this.result().lines.map((line: DiffLine, index) => {
      const mark = line.line === null ? undefined : noted.get(line.line);
      return {
        id: `line-${index}`,
        kind: line.kind,
        line: line.line,
        source: line.text,
        tone: mark?.tone ?? null,
        note: mark?.text ?? null,
      };
    });
  });

  private readonly rows = computed<(PlainRow | SkipRow)[]>(() => {
    const all = this.all();
    if (!this.partial()) {
      return all;
    }
    const keep = new Uint8Array(all.length);
    all.forEach((row, index) => {
      if (row.kind === 'same' && row.tone === null) {
        return;
      }
      keep.fill(1, Math.max(0, index - DIFF_CONTEXT), index + DIFF_CONTEXT + 1);
    });
    if (!keep.includes(1)) {
      return [];
    }
    const rows: (PlainRow | SkipRow)[] = [];
    let skipped = 0;
    const skip = (at: number): void => {
      if (skipped > 0) {
        const text = this.i18n.t('keel.diff.skipped', { count: skipped });
        rows.push({ id: `skip-${at}`, kind: 'skip', count: skipped, text });
        skipped = 0;
      }
    };
    all.forEach((row, index) => {
      if (keep[index] === 1) {
        skip(index);
        rows.push(row);
      } else {
        skipped += 1;
      }
    });
    skip(all.length);
    return rows;
  });

  protected readonly drawn = computed(() => {
    const yaml = this.language() === 'yaml';
    const all = this.rows();
    const code = all.filter((row): row is PlainRow => row.kind !== 'skip');
    const line = this.revealed();
    const target = line === null ? -1 : code.findIndex((row) => row.line === line);
    const start =
      target < KEEL_DIFF_ROW_LIMIT
        ? 0
        : Math.min(target - KEEL_DIFF_ROW_LIMIT / 2, code.length - KEEL_DIFF_ROW_LIMIT);
    const rows: (CodeRow | SkipRow)[] = [];
    let at = 0;
    let hidden = 0;
    for (const row of all) {
      const inside = at >= start && at < start + KEEL_DIFF_ROW_LIMIT;
      if (row.kind === 'skip') {
        if (inside) {
          rows.push(row);
        }
        continue;
      }
      at += 1;
      if (!inside) {
        hidden += row.kind === 'same' ? 0 : 1;
        continue;
      }
      const tokens: Token[] = yaml
        ? highlightYaml(row.source)
        : [{ kind: 'plain', text: row.source }];
      rows.push({ ...row, tokens });
    }
    return { rows, start, total: code.length, hidden };
  });

  protected readonly limitNote = computed(() => {
    const { start, total } = this.drawn();
    if (total <= KEEL_DIFF_ROW_LIMIT) {
      return null;
    }
    return start === 0
      ? this.i18n.t('keel.diff.first', { shown: KEEL_DIFF_ROW_LIMIT, total })
      : this.i18n.t('keel.diff.window', {
          from: start + 1,
          to: start + KEEL_DIFF_ROW_LIMIT,
          total,
        });
  });

  protected readonly changesNote = computed(() => {
    const { hidden } = this.drawn();
    if (hidden > 0) {
      return this.i18n.t('keel.diff.hidden', { count: hidden });
    }
    const count = this.beyond();
    return this.partial() && count > 0
      ? this.i18n.t('keel.diff.beyond', { count, limit: KEEL_DIFF_ROW_LIMIT })
      : null;
  });

  protected readonly modes = computed<PhxSwitcherOption<KeelDiffMode>[]>(() =>
    (['whole', 'changes'] as const).map((value) => ({
      value,
      label: this.i18n.t(`keel.diff.mode.${value}`),
    })),
  );
  protected readonly note = computed(() => {
    const result = this.result();
    if (result.status === 'too-large') {
      return this.i18n.t('keel.diff.tooLarge');
    }
    if (result.status === 'too-different') {
      return this.i18n.t('keel.diff.tooDifferent');
    }
    if (result.endings) {
      return this.i18n.t('keel.diff.endings');
    }
    return this.partial() && !result.changed && this.marks().length === 0
      ? this.i18n.t('keel.diff.same')
      : null;
  });
  protected readonly text = computed(() => ({
    label: this.label() ?? this.i18n.t('keel.diff.label'),
    mode: this.i18n.t('keel.diff.mode.label'),
    add: this.i18n.t('keel.diff.added'),
    del: this.i18n.t('keel.diff.removed'),
  }));

  constructor() {
    effect(() => {
      this.result();
      untracked(() => {
        if (this.beyond() > 0) {
          this.mode.set('changes');
        }
      });
    });
  }

  protected sign(kind: DiffKind): string {
    return SIGNS[kind];
  }

  reveal(line: number): boolean {
    if (!this.rows().some((row) => row.kind !== 'skip' && row.line === line)) {
      if (!this.all().some((row) => row.line === line)) {
        return false;
      }
      this.mode.set('whole');
    }
    this.revealed.set(line);
    this.changes.detectChanges();
    const row = this.host.nativeElement.querySelector<HTMLElement>(`[data-line="${line}"]`);
    row?.scrollIntoView({ block: 'center', inline: 'nearest' });
    row?.focus({ preventScroll: true });
    return true;
  }
}
