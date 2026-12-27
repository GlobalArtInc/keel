import { readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { HttpErrorResponse } from '@angular/common/http';
import { ApplicationRef } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
  KeelRestart,
  TASK_GET,
  type DownloadResult,
  type TaskDetail,
} from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';
import type { Boot, Descriptor, Envelope, TaskProgress, TaskRef } from '@globalart/keel/meta';
import { KeelTasks, TASK_POLL_MS, TASK_QUIET_MS, type TaskOpener } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons, type PhxToastItem } from '@globalart/phoenix-ui';
import { throwError } from 'rxjs';
import { KeelFollowedActions } from './action/arrival';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const FUNCTIONS = resolve(__dirname, '../../../../../contracts/dump/admin/functions');
const TASK = '01J9Q3W6B1R8N5X2K4T7M0V9T1';
const DOWNLOAD = 'task.download';
const TOAST = `keel-task-${TASK}`;
const OPENER: TaskOpener = { title: 'Export zones', func: 'dns.zone.export' };

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const BOOT = load<Boot>('boot.json');
const KEPT = `keel.tasks.${BOOT.principal?.id}`;
const RECORD = JSON.stringify([{ id: TASK, func: OPENER.func, title: OPENER.title }]);

const NOTED: Descriptor = {
  keel: 1,
  name: 'dns.zone.export',
  module: 'dns',
  kind: 'action',
  mode: 'write',
  access: { level: 'user' },
  params: { type: 'object', properties: {} },
  result: {
    type: 'object',
    properties: { left: { type: 'array', items: { type: 'string' }, 'x-ui': { notice: true } } },
  },
  ui: null,
};

const MESSAGES = {
  keel: {
    error: {
      request: '{message} (request {id})',
      unauthenticated: 'Sign in again',
      not_found: 'Not found',
    },
    shell: {
      tasks: {
        background: 'Running in the background',
        details: 'Details',
        failed: 'The task {function} failed',
      },
    },
  },
  task: { state: { cancelled: 'Cancelled', done: 'Done', interrupted: 'Interrupted' } },
  dns: {
    zone: {
      done: { export: 'Exported {zones} zones' },
      error: { export_failed: 'The zone {name} could not be exported' },
    },
  },
};

function ok<T>(data: T, requestId = 'req-task'): Envelope<T> {
  return { ok: true, data, meta: { requestId } };
}

function ref(): TaskRef {
  return { task: { id: TASK } };
}

function frame(patch: Partial<TaskProgress>): TaskProgress {
  return { id: TASK, function: 'dns.zone.export', state: 'running', done: 0, ...patch };
}

function detail(patch: Partial<TaskDetail>): TaskDetail {
  return {
    id: TASK,
    function: 'dns.zone.export',
    class: 'export',
    state: 'running',
    progress: '0',
    done: 0,
    resumable: false,
    requestId: 'req-job',
    createdAt: '2026-09-20T10:00:00Z',
    accountId: 'a',
    principalId: 'p',
    params: {},
    logTail: [],
    ...patch,
  };
}

function client(): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [NOTED],
    catalogue: { lang: 'en', messages: MESSAGES },
  });
}

async function boot(mock: KeelMockClient): Promise<QuietEventSource> {
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  TestBed.inject(KeelEvents).subscribe();
  const stream = QuietEventSource.last();
  if (stream === null) {
    throw new Error('the event stream did not open');
  }
  stream.open();
  return stream;
}

function tick(): void {
  TestBed.inject(ApplicationRef).tick();
}

async function advance(ms = 0): Promise<void> {
  await jest.advanceTimersByTimeAsync(ms);
  await jest.advanceTimersByTimeAsync(0);
  tick();
}

function toasts(): PhxToastItem[] {
  return TestBed.inject(PhxToastService).toasts();
}

function expecting(): jest.SpyInstance {
  return jest.spyOn(TestBed.inject(KeelRestart), 'expect').mockImplementation(() => undefined);
}

function answersWithTask({ ui, result }: Descriptor): boolean {
  const defs = isObject(result) ? result['$defs'] : null;
  return ui?.result === 'task' || (isObject(defs) && 'TaskLink' in defs);
}

function showsOnce(node: unknown): boolean {
  if (typeof node !== 'object' || node === null) {
    return false;
  }
  const marks = isObject(node) ? node['x-keel'] : null;
  return (isObject(marks) && marks['once'] === true) || Object.values(node).some(showsOnce);
}

describe('the contract of the functions that answer with a task', () => {
  it('no function that answers with a task shows a value once', () => {
    const tasked = readdirSync(FUNCTIONS)
      .map((file) => JSON.parse(readFileSync(join(FUNCTIONS, file), 'utf8')) as Descriptor)
      .filter(answersWithTask);
    expect(tasked.length).toBeGreaterThan(0);
    expect(
      tasked.filter(({ result }) => showsOnce(result)).map((descriptor) => descriptor.name),
    ).toEqual([]);
  });
});

describe('KeelTasks', () => {
  beforeEach(() => {
    QuietEventSource.reset();
    jest.useFakeTimers();
  });

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    sessionStorage.clear();
    jest.useRealTimers();
  });

  it('a task longer than a second is told once in the background, and its end replaces that toast', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done' })));
    const stream = await boot(mock);
    const tasks = TestBed.inject(KeelTasks);
    tasks.details$.subscribe();

    const outcome = tasks.follow(ref(), OPENER);
    await advance(TASK_QUIET_MS);
    expect(document.querySelector('[aria-modal]')).toBeNull();
    expect(toasts()).toEqual([
      expect.objectContaining({
        id: TOAST,
        status: 'info',
        title: 'Export zones',
        text: 'Running in the background',
        action: expect.objectContaining({ label: 'Details' }),
      }),
    ]);

    stream.emit('task.progress', frame({ state: 'done' }));
    await advance();
    expect(await outcome).toEqual(ok(null, 'req-job'));
    expect(toasts()).toEqual([
      expect.objectContaining({ id: TOAST, status: 'success', text: 'Done', action: null }),
    ]);
  });

  it('a task shorter than a second is told by its end alone, and a restart it announces covers the page', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done', result: { zones: 3, restart: true } })));
    const stream = await boot(mock);
    const expected = expecting();

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    expect(sessionStorage.getItem(KEPT)).toBe(RECORD);
    stream.emit('task.progress', frame({ state: 'done' }));
    await advance();
    expect((await outcome)?.ok).toBe(true);
    await advance(TASK_QUIET_MS);

    expect(toasts()).toEqual([
      expect.objectContaining({ status: 'success', text: 'Exported 3 zones' }),
    ]);
    expect(expected).toHaveBeenCalledTimes(1);
    expect(sessionStorage.getItem(KEPT)).toBeNull();
  });

  it('a failure stays until closed, names the request and leads to the task', async () => {
    const mock = client();
    const error = {
      code: 'internal' as const,
      key: 'dns.zone.error.export_failed',
      params: { name: 'a.example.test' },
      requestId: 'req-9',
    };
    mock.answer(TASK_GET, ok(detail({ state: 'failed', error })));
    const stream = await boot(mock);
    const tasks = TestBed.inject(KeelTasks);
    const opened: string[] = [];
    tasks.details$.subscribe((id) => opened.push(id));

    const outcome = tasks.follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'failed' }));
    await advance();

    expect(await outcome).toEqual({ ok: false, error });
    const [toast] = toasts();
    expect(toast.status).toBe('danger');
    expect(toast.timeout).toBe(0);
    expect(toast.text).toBe('The zone a.example.test could not be exported (request req-9)');
    const shown = TestBed.inject(PhxToastService).ref(toast.id);
    if (shown !== null) {
      toast.action?.handler?.(shown);
    }
    expect(opened).toEqual([TASK]);
  });

  it('a cancelled task says so and answers nothing', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'cancelled' })));
    const stream = await boot(mock);

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'cancelled' }));
    await advance();

    expect(await outcome).toBeNull();
    expect(toasts()).toEqual([
      expect.objectContaining({ status: 'info', text: 'Cancelled', action: null }),
    ]);
  });

  it('a result with a download member fetches the download route and hands the blob to the browser', async () => {
    const mock = client();
    const link = { function: DOWNLOAD, params: { id: TASK } };
    mock.answer(TASK_GET, ok(detail({ state: 'done', result: { exported: 2, download: link } })));
    const file: DownloadResult = {
      ok: true,
      file: { blob: new Blob(['a,b\n']), filename: 'zones.csv' },
    };
    mock.file(DOWNLOAD, file);
    const created: Blob[] = [];
    const revoked: string[] = [];
    const clicks: string[] = [];
    URL.createObjectURL = jest.fn((blob: Blob) => {
      created.push(blob);
      return 'blob:zones';
    });
    URL.revokeObjectURL = jest.fn((url: string) => void revoked.push(url));
    const click = jest.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      clicks.push(`${this.getAttribute('href')} as ${this.download}`);
    });
    const stream = await boot(mock);

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'done', done: 2, total: 2 }));
    await advance();

    expect(await outcome).toEqual(ok({ exported: 2, download: link }, 'req-job'));
    expect(mock.downloads).toEqual([{ func: DOWNLOAD, params: { id: TASK } }]);
    expect(created).toEqual([file.ok ? file.file.blob : null]);
    expect(clicks).toEqual(['blob:zones as zones.csv']);
    click.mockRestore();
  });

  it('a silent server does not end the follow, and its restart is not waited for again', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done', result: { restart: true } })));
    const answer = mock.call.bind(mock);
    let silent = 3;
    jest.spyOn(mock, 'call').mockImplementation((func, params, options) => {
      if (func === TASK_GET && silent > 0) {
        silent -= 1;
        return throwError(() => new HttpErrorResponse({ status: 502 }));
      }
      return answer(func, params, options);
    });
    await boot(mock);
    const expected = expecting();

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    await advance(TASK_POLL_MS * 3);
    expect(silent).toBe(0);
    expect(toasts()).toEqual([]);

    await advance(TASK_POLL_MS);
    expect((await outcome)?.ok).toBe(true);
    expect(toasts()).toEqual([expect.objectContaining({ status: 'success' })]);
    expect(expected).not.toHaveBeenCalled();
  });

  it('an interrupted task is waited for while the server will resume it, and ends otherwise', async () => {
    const mock = client();
    mock.answer(TASK_GET, [
      ok(detail({ state: 'interrupted', resumable: true })),
      ok(detail({ state: 'interrupted' })),
    ]);
    const stream = await boot(mock);

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'interrupted' }));
    await advance();
    expect(toasts()).toEqual([]);

    await advance(TASK_POLL_MS);
    expect(await outcome).toBeNull();
    expect(toasts()).toEqual([
      expect.objectContaining({ status: 'warning', text: 'Interrupted', timeout: 0 }),
    ]);
  });

  it('a reload takes up the kept task at once and does not cover the page for an old restart', async () => {
    sessionStorage.setItem(KEPT, RECORD);
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done', result: { restart: true } })));
    await boot(mock);
    const expected = expecting();

    TestBed.inject(KeelTasks);
    tick();
    await advance();

    expect(mock.callsOf(TASK_GET)).toHaveLength(1);
    expect(toasts()).toEqual([expect.objectContaining({ id: TOAST, status: 'success' })]);
    expect(sessionStorage.getItem(KEPT)).toBeNull();
    expect(expected).not.toHaveBeenCalled();
  });

  it('a change of user stops the follow without a word, the return takes it up, and only an end reaches the screens', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done' })));
    await boot(mock);
    const ended: string[] = [];
    TestBed.inject(KeelFollowedActions).ended$.subscribe((func) => ended.push(func));

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    await advance(TASK_QUIET_MS);
    TestBed.inject(KeelBoot).drop();
    tick();
    await advance(TASK_POLL_MS);

    expect(await outcome).toBeNull();
    expect(toasts()).toEqual([]);
    expect(ended).toEqual([]);
    expect(mock.callsOf(TASK_GET)).toHaveLength(0);
    expect(sessionStorage.getItem(KEPT)).toBe(RECORD);

    await TestBed.inject(KeelBoot).load();
    tick();
    await advance();

    expect(toasts()).toEqual([expect.objectContaining({ status: 'success' })]);
    expect(ended).toEqual(['dns.zone.export']);
    expect(sessionStorage.getItem(KEPT)).toBeNull();
  });

  it('a notice in the result takes the place of the success', async () => {
    const mock = client();
    mock.answer(TASK_GET, ok(detail({ state: 'done', result: { left: ['one is left'] } })));
    const stream = await boot(mock);

    const outcome = TestBed.inject(KeelTasks).follow(ref(), OPENER);
    await advance(TASK_QUIET_MS);
    stream.emit('task.progress', frame({ state: 'done' }));
    await advance();

    expect((await outcome)?.ok).toBe(true);
    expect(toasts()).toEqual([expect.objectContaining({ status: 'warning', text: 'one is left' })]);
  });

  it('a refused task.get keeps the record only when the session is over', async () => {
    const mock = client();
    const gone: Envelope = {
      ok: false,
      error: { code: 'not_found', key: 'keel.error.not_found' },
    };
    mock.answer(TASK_GET, [
      { ok: false, error: { code: 'unauthenticated', key: 'keel.error.unauthenticated' } },
      gone,
    ]);
    const stream = await boot(mock);
    const tasks = TestBed.inject(KeelTasks);
    const ended: string[] = [];
    TestBed.inject(KeelFollowedActions).ended$.subscribe((func) => ended.push(func));
    tick();
    await advance();

    const first = tasks.follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'done' }));
    await advance();
    expect(await first).toBeNull();
    expect(toasts()).toEqual([]);
    expect(ended).toEqual([]);
    expect(sessionStorage.getItem(KEPT)).toBe(RECORD);

    const second = tasks.follow(ref(), OPENER);
    stream.emit('task.progress', frame({ state: 'done' }));
    await advance();
    expect(await second).toEqual(gone);
    expect(toasts()).toEqual([expect.objectContaining({ status: 'danger', text: 'Not found' })]);
    expect(ended).toEqual(['dns.zone.export']);
    expect(sessionStorage.getItem(KEPT)).toBeNull();
  });
});
