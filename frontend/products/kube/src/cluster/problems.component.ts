import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxIconComponent } from '@globalart/phoenix-ui';
import { noneText } from '../shared/showing';
import { moment } from '../shared/time';
import { KEYS, type ProblemView } from './cluster';

export interface ProblemRow {
  id: string;
  name: string;
  what: string;
  advice: string | null;
  when: string;
  target: string | null;
}

@Component({
  selector: 'keel-kube-problems',
  imports: [PhxIconComponent],
  template: `
    @if (rows().length) {
      <ul>
        @for (row of rows(); track row.id) {
          <li>
            <phx-icon class="sign" name="triangle-alert" />
            <div class="text">
              <span>
                @if (row.target; as target) {
                  <button type="button" class="link name" (click)="opened.emit(target)">
                    {{ row.name }}</button
                  >:
                } @else {
                  <span class="name">{{ row.name }}</span
                  >:
                }
                {{ row.what }}
              </span>
              @if (row.advice) {
                <span class="advice">{{ row.advice }}</span>
              }
            </div>
            <span class="when">{{ row.when }}</span>
          </li>
        }
      </ul>
    } @else {
      <p class="none">{{ emptyText() }}</p>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    ul {
      padding: 0;
      margin: 0;
      font: var(--phx-text-14);
      list-style: none;
    }
    li {
      display: flex;
      gap: 12px;
      align-items: flex-start;
      padding: 10px 0;
      border-bottom: 1px solid var(--phx-line);
    }
    li:first-child {
      padding-top: 0;
    }
    li:last-child {
      padding-bottom: 0;
      border-bottom: 0;
    }
    .sign {
      flex-shrink: 0;
      color: var(--phx-warning);
    }
    .text {
      display: flex;
      flex: 1 1 auto;
      flex-direction: column;
      min-width: 0;
      overflow-wrap: anywhere;
    }
    .advice,
    .when {
      color: var(--phx-ink-muted);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeProblemsComponent {
  readonly problems = input.required<readonly ProblemView[]>();
  readonly silent = input(false);
  readonly elsewhere = input(0);
  readonly linked = input(false);

  readonly opened = output<string>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly emptyText = computed(() => {
    const t = (key: string) => this.i18n.t(key);
    return this.silent() ? t(KEYS.noProblemsSeen) : noneText(this.elsewhere(), KEYS.noProblems, t);
  });
  protected readonly rows = computed<ProblemRow[]>(() =>
    this.problems().map((problem) => {
      const advice = `${problem.reason}.advice`;
      return {
        id: [problem.kind, problem.target ?? problem.name, problem.reason].join('/'),
        name: problem.name,
        what: this.i18n.t(problem.reason, problem.params),
        advice: this.i18n.has(advice) ? this.i18n.t(advice, problem.params) : null,
        when: problem.since ? moment(problem.since, this.dates) : '',
        target: this.linked() && problem.kind === 'workload' ? (problem.target ?? null) : null,
      };
    }),
  );
}
