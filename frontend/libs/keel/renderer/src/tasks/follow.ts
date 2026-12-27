import { DOCUMENT } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { DestroyRef, Injectable, computed, effect, inject, untracked } from '@angular/core';
import {
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
  KeelRestart,
  TASK_GET,
  UNAUTHENTICATED_KEY,
  announcesRestart,
  isActive,
  isDownloadRef,
  type TaskDetail,
} from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type {
  CallError,
  Envelope,
  Id,
  TaskProgress,
  TaskRef,
  TaskState,
} from '@globalart/keel/meta';
import {
  PHX_TOAST_DEFAULT_TIMEOUT,
  PhxToastService,
  type PhxToastAction,
  type PhxToastStatus,
} from '@globalart/phoenix-ui';
import { Subject, Subscription, filter, firstValueFrom, type Observable } from 'rxjs';
import { KeelFollowedActions } from '../action/arrival';
import { ownDoneText } from '../action/facts';
import { describeError } from '../messages';
import { KeelDownloads } from './download';
import { KeelKeptTasks, type KeptTask } from './kept';
import { KeelNotices } from './notices';

export const TASK_POLL_MS = 5000;
export const TASK_QUIET_MS = 1000;
export const TASK_STARTED_MS = 5000;
export const TASK_FAILED_KEY = 'keel.shell.tasks.failed';
export const TASK_BACKGROUND_KEY = 'keel.shell.tasks.background';
export const TASK_DETAILS_KEY = 'keel.shell.tasks.details';
export const TASK_STATE_KEY = 'task.state';

export interface TaskOpener {
  title: string;
  func: string;
}

export type Frame = Pick<TaskProgress, 'state' | 'done' | 'total' | 'message'>;

export function valueOf(frame: Frame): number | null {
  const total = frame.total ?? null;
  if (total === null || total <= 0) {
    return null;
  }
  return Math.min(100, Math.round((frame.done / total) * 100));
}

export function failureOf(detail: TaskDetail): CallError {
  return (
    detail.error ?? {
      code: 'internal',
      key: TASK_FAILED_KEY,
      params: { function: detail.function },
      requestId: detail.requestId ?? null,
    }
  );
}

const SILENT_STATUSES: readonly number[] = [0, 502, 503, 504];

function isSilence(error: unknown): boolean {
  return error instanceof HttpErrorResponse && SILENT_STATUSES.includes(error.status);
}

function isGoing(detail: TaskDetail): boolean {
  return isActive(detail.state) || (detail.state === 'interrupted' && detail.resumable);
}

function outcomeOf(detail: TaskDetail): Envelope | null {
  if (detail.state === 'done') {
    return {
      ok: true,
      data: detail.result ?? null,
      meta: { requestId: detail.requestId ?? '' },
    };
  }
  return detail.state === 'failed' ? { ok: false, error: failureOf(detail) } : null;
}

interface FollowDeps {
  client: KeelClient;
  events: KeelEvents;
  i18n: KeelI18n;
  toasts: PhxToastService;
  downloads: KeelDownloads;
  notices: KeelNotices;
  restart: KeelRestart;
  kept: KeelKeptTasks;
  followed: KeelFollowedActions;
  document: Document;
  details: (id: Id) => PhxToastAction | null;
  left: (id: Id) => void;
}

class TaskFollow {
  private readonly toast: string;
  private readonly frames = new Subscription();
  private quiet: ReturnType<typeof setTimeout> | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private resolve: (outcome: Envelope | null) => void = () => undefined;
  private released = false;
  private over = false;
  private asking = false;
  private again = false;
  private announced = false;
  private silent = false;
  private seen: boolean;

  readonly outcome: Promise<Envelope | null>;

  constructor(
    private readonly deps: FollowDeps,
    private readonly task: KeptTask,
    readonly principal: Id | null,
    private readonly restored: boolean,
  ) {
    this.toast = `keel-task-${task.id}`;
    this.seen = !restored;
    this.outcome = deps.followed.during(
      task.func,
      new Promise<Envelope | null>((resolve) => {
        this.resolve = resolve;
      }),
    );
  }

  begin(): void {
    this.frames.add(
      this.deps.events.taskProgress$
        .pipe(filter((frame) => frame.id === this.task.id))
        .subscribe((frame) => this.progressed(frame)),
    );
    if (this.restored) {
      void this.check();
      return;
    }
    this.quiet = setTimeout(() => this.announce(), TASK_QUIET_MS);
    this.arm();
  }

  halt(): void {
    if (this.over) {
      return;
    }
    this.release();
    this.withdraw();
    this.settle(null);
  }

  private progressed(frame: TaskProgress): void {
    if (isActive(frame.state)) {
      this.seen = true;
      this.arm();
    } else if (this.asking) {
      this.again = true;
    } else {
      void this.check();
    }
  }

  private arm(): void {
    this.disarm();
    this.timer = setTimeout(() => void this.check(), TASK_POLL_MS);
  }

  private disarm(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private async check(): Promise<void> {
    if (this.released || this.asking) {
      return;
    }
    this.asking = true;
    this.again = false;
    let answer: Envelope<TaskDetail> | null;
    try {
      answer = await firstValueFrom(
        this.deps.client.call<TaskDetail>(TASK_GET, { id: this.task.id }),
      );
    } catch (error: unknown) {
      answer = isSilence(error) ? null : { ok: false, error: unreachable(error) };
    }
    this.asking = false;
    if (!this.released) {
      this.answered(answer);
    }
  }

  private answered(answer: Envelope<TaskDetail> | null): void {
    if (answer === null) {
      this.silent = true;
      this.arm();
    } else if (!answer.ok) {
      this.refused(answer, answer.error);
    } else if (isGoing(answer.data)) {
      this.seen = true;
      this.arm();
      if (this.again) {
        void this.check();
      }
    } else {
      void this.conclude(answer.data);
    }
  }

  private refused(outcome: Envelope, error: CallError): void {
    if (error.key === UNAUTHENTICATED_KEY) {
      this.halt();
      return;
    }
    this.release();
    if (!this.restored) {
      this.fail(error);
    }
    this.forget();
    this.settle(this.restored ? null : outcome);
  }

  private async conclude(detail: TaskDetail): Promise<void> {
    this.release();
    const outcome = outcomeOf(detail);
    try {
      await this.report(detail, outcome);
    } finally {
      this.finish(outcome);
    }
  }

  private async report(detail: TaskDetail, outcome: Envelope | null): Promise<void> {
    if (outcome?.ok) {
      await this.succeed(outcome.data);
    } else if (outcome !== null) {
      this.fail(outcome.error);
    } else if (detail.state === 'cancelled') {
      this.end('info', this.stateText('cancelled'), PHX_TOAST_DEFAULT_TIMEOUT, null);
    } else {
      this.end('warning', this.stateText('interrupted'), 0, this.deps.details(this.task.id));
    }
  }

  private async succeed(result: unknown): Promise<void> {
    if (announcesRestart(result) && this.seen && !this.silent) {
      this.deps.restart.expect();
    }
    let saved = true;
    if (isDownloadRef(result)) {
      saved = (await this.deps.downloads.save(result.download, this.task.title)).ok;
      if (this.over) {
        return;
      }
      if (!saved) {
        this.withdraw();
      }
    }
    const told = await this.deps.notices.tell(this.task.func, result, this.task.title);
    if (this.over) {
      return;
    }
    if (told) {
      this.withdraw();
    } else if (saved) {
      const own = ownDoneText(this.deps.i18n, this.task.func, result);
      this.end('success', own ?? this.stateText('done'), PHX_TOAST_DEFAULT_TIMEOUT, null);
    }
  }

  private finish(outcome: Envelope | null): void {
    if (this.over) {
      return;
    }
    this.forget();
    this.deps.followed.finished(this.task.func);
    this.settle(outcome);
  }

  private release(): void {
    this.released = true;
    this.frames.unsubscribe();
    this.disarm();
    if (this.quiet !== null) {
      clearTimeout(this.quiet);
      this.quiet = null;
    }
  }

  private settle(outcome: Envelope | null): void {
    this.over = true;
    this.deps.left(this.task.id);
    this.resolve(outcome);
  }

  private forget(): void {
    if (this.principal !== null) {
      this.deps.kept.forget(this.principal, this.task.id);
    }
  }

  private announce(): void {
    this.quiet = null;
    this.announced = true;
    this.say(
      'info',
      this.deps.i18n.t(TASK_BACKGROUND_KEY),
      TASK_STARTED_MS,
      this.deps.details(this.task.id),
    );
  }

  private withdraw(): void {
    if (this.announced) {
      this.announced = false;
      this.deps.toasts.close(this.toast);
    }
  }

  private fail(error: CallError): void {
    const text = describeError(this.deps.i18n, error);
    this.end('danger', text, 0, this.deps.details(this.task.id));
  }

  private stateText(state: TaskState): string {
    return this.deps.i18n.t(`${TASK_STATE_KEY}.${state}`);
  }

  private end(
    status: PhxToastStatus,
    text: string,
    timeout: number,
    action: PhxToastAction | null,
  ): void {
    this.announced = false;
    this.say(status, text, this.deps.document.hidden ? 0 : timeout, action);
  }

  private say(
    status: PhxToastStatus,
    text: string,
    timeout: number,
    action: PhxToastAction | null,
  ): void {
    this.deps.toasts.show({
      id: this.toast,
      title: this.task.title,
      closable: true,
      icon: null,
      status,
      text,
      timeout,
      action,
    });
  }
}

@Injectable({ providedIn: 'root' })
export class KeelTasks {
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly kept = inject(KeelKeptTasks);
  private readonly wanted = new Subject<Id>();
  private readonly follows = new Map<Id, TaskFollow>();
  private readonly deps: FollowDeps = {
    client: inject(KeelClient),
    events: inject(KeelEvents),
    i18n: this.i18n,
    toasts: inject(PhxToastService),
    downloads: inject(KeelDownloads),
    notices: inject(KeelNotices),
    restart: inject(KeelRestart),
    kept: this.kept,
    followed: inject(KeelFollowedActions),
    document: inject(DOCUMENT),
    details: (id) => this.detailsAction(id),
    left: (id) => this.follows.delete(id),
  };

  readonly details$: Observable<Id> = this.wanted.asObservable();

  constructor() {
    const principal = computed(() => this.principal());
    effect(() => {
      const id = principal();
      untracked(() => this.principalAt(id));
    });
    inject(DestroyRef).onDestroy(() => this.haltWhere(() => true));
  }

  open(id: Id): void {
    this.wanted.next(id);
  }

  follow<T = unknown>(ref: TaskRef, opener: TaskOpener): Promise<Envelope<T> | null> {
    const id = ref.task.id;
    const running = this.follows.get(id);
    if (running !== undefined) {
      return running.outcome as Promise<Envelope<T> | null>;
    }
    const task: KeptTask = { id, func: opener.func, title: opener.title };
    const principal = this.principal();
    if (principal !== null) {
      this.kept.keep(principal, task);
    }
    return this.start(task, principal, false) as Promise<Envelope<T> | null>;
  }

  private principal(): Id | null {
    return this.boot.principal()?.id ?? null;
  }

  private principalAt(principal: Id | null): void {
    this.haltWhere((follow) => follow.principal !== principal);
    if (principal === null) {
      return;
    }
    for (const task of this.kept.list(principal)) {
      if (!this.follows.has(task.id)) {
        void this.start(task, principal, true);
      }
    }
  }

  private haltWhere(matches: (follow: TaskFollow) => boolean): void {
    for (const follow of [...this.follows.values()].filter(matches)) {
      follow.halt();
    }
  }

  private start(task: KeptTask, principal: Id | null, restored: boolean): Promise<Envelope | null> {
    const follow = new TaskFollow(this.deps, task, principal, restored);
    this.follows.set(task.id, follow);
    follow.begin();
    return follow.outcome;
  }

  private detailsAction(id: Id): PhxToastAction | null {
    return this.wanted.observed
      ? { label: this.i18n.t(TASK_DETAILS_KEY), handler: () => this.open(id) }
      : null;
  }
}
