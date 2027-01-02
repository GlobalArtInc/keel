import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, fakeAsync, tick, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router, provideRouter } from '@angular/router';
import {
  KeelClient,
  KeelDates,
  KeelEvents,
  KeelI18n,
  type CallOptions,
} from '@globalart/keel/client';
import type {
  CallError,
  Descriptor,
  Envelope,
  Event as KeelEvent,
  Messages,
} from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelAside, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject, throwError } from 'rxjs';
import {
  POLL_MS,
  WORKLOAD_GET,
  WORKLOAD_LOG,
  WORKLOAD_POD_DELETE,
  WORKLOAD_RESTART,
  WORKLOAD_ROLLBACK,
  WORKLOAD_SCALE,
  type WorkloadPage,
} from './workload/workload';
import { FakeAside } from './shared/beside.fixtures';
import { RECONNECT_MAX_MS, RECONNECT_MIN_MS } from './workload/follow-log';
import { KubeWorkloadComponent } from './workload/workload.component';
import {
  HEALTHY,
  MANAGED,
  MANAGER_LEFT_OUT,
  PARTIAL,
  SICK_POD,
  SILENT,
  TROUBLED,
} from './workload/workload.fixtures';
import { WORKLOAD_YAML } from './workload/yaml';

const EN = resolve(__dirname, '../../../../products/kube/crates/kube-clusters/i18n/en.json');

const ONE_POD: WorkloadPage = { ...HEALTHY, pods: [HEALTHY.pods[0]], podsTotal: 1 };

const DONE = { id: 'wl_1', status: 'progress', ready: 2, wanted: 5, seen: true };

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

function failed(error: CallError): Envelope {
  return { ok: false, error };
}

class HeldClient extends KeelMockClient {
  readonly held: Subject<Envelope>[] = [];
  holding: string | null = null;
  dropping: string | null = null;

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    if (func === this.dropping) {
      this.calls.push({ func, params, options });
      return throwError(() => new Error('the connection was lost'));
    }
    if (func !== this.holding) {
      return super.call<T>(func, params, options);
    }
    this.calls.push({ func, params, options });
    const answer = new Subject<Envelope>();
    this.held.push(answer);
    return answer as unknown as Observable<Envelope<T>>;
  }

  respond(index: number, envelope: Envelope): void {
    this.held[index].next(envelope);
    this.held[index].complete();
  }
}

interface Setup {
  answers?: Record<string, Envelope | Envelope[]>;
  descriptors?: Descriptor[];
  messages?: Messages;
  aside?: FakeAside;
}

function setUp(
  page: WorkloadPage,
  { answers = {}, descriptors = [], messages = {}, aside }: Setup = {},
) {
  const client = new HeldClient({
    answers: { [WORKLOAD_GET]: ok(page), ...answers },
    descriptors,
    catalogue: { lang: 'en', messages },
  });
  const events = new Subject<KeelEvent>();
  TestBed.configureTestingModule({
    imports: [KubeWorkloadComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelNavigation, useValue: { leave: jest.fn() } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } },
      ...(aside === undefined ? [] : [{ provide: KeelAside, useValue: aside }]),
    ],
  });
  const confirm = jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(true);
  return { client, events, confirm };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function open(fixture: ComponentFixture<KubeWorkloadComponent>) {
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  return { fixture, element, find, screen: fixture.componentInstance };
}

async function render(page: WorkloadPage, setup: Setup = {}) {
  const prepared = setUp(page, setup);
  return { ...prepared, ...(await open(TestBed.createComponent(KubeWorkloadComponent))) };
}

describe('the page of a workload', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  async function beside(page: WorkloadPage, url: string, aside = new FakeAside()) {
    setUp(page, { aside, answers: { [WORKLOAD_YAML]: ok({ text: '', version: '1' }) } });
    await TestBed.inject(Router).navigateByUrl(url);
    return open(TestBed.createComponent(KubeWorkloadComponent));
  }

  it('keeps its tab in the address beside a list and asks for room to edit', async () => {
    const aside = new FakeAside();
    const widen = jest.spyOn(aside, 'widen');
    const { fixture, find, screen } = await beside(HEALTHY, '/#logs', aside);
    const router = TestBed.inject(Router);

    expect(screen.tab()).toBe('logs');
    expect(find('button.leading')).toBeNull();
    await screen.selectTab(0);
    await settle(fixture);
    expect(router.url).toBe('/');

    find<HTMLButtonElement>('button.edit-yaml')?.click();
    await settle(fixture);

    expect(widen).toHaveBeenCalledTimes(1);
    expect(router.url).toBe('/#yaml');
  });

  it('opens the overview where the address names a YAML tab it may not have', async () => {
    const closed = { ...HEALTHY, actions: [], actionsReason: 'kube.workload.error.view_only' };
    const { screen } = await beside(closed, '/#yaml');

    expect(screen.tab()).toBe('overview');
  });

  it('reads the tab from the address on the full page and keeps it there', async () => {
    setUp(HEALTHY);
    await TestBed.inject(Router).navigateByUrl('/#logs');
    const { fixture, screen } = await open(TestBed.createComponent(KubeWorkloadComponent));

    expect(screen.tab()).toBe('logs');
    await screen.selectTab(0);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/');
  });

  it.each([
    [
      ok({ ...HEALTHY, live: false, reason: 'kube.workload.error.namespace', pods: [] }),
      'kube.workload.error.namespace',
    ],
    [
      failed({ code: 'forbidden', key: 'kube.object.refusal.left_out.text' }),
      'kube.object.refusal.left_out.text',
    ],
  ])('leaves only the reason once the namespace is withdrawn: %#', async (answer, reason) => {
    const { fixture, element, find, screen } = await render(HEALTHY, {
      answers: { [WORKLOAD_GET]: [ok(HEALTHY), answer] },
    });

    for (let read = 0; read < 2; read++) {
      screen.load();
      await settle(fixture);

      expect(screen.page()).toBeNull();
      expect(find('phx-page-header')).toBeNull();
      expect(element.textContent).toContain(reason);
    }
  });

  it('keeps what it read when the next read does not arrive', async () => {
    const { fixture, find, screen } = await render(HEALTHY, {
      answers: {
        [WORKLOAD_GET]: [ok(HEALTHY), failed({ code: 'unavailable', key: 'keel.error.offline' })],
      },
    });

    screen.load();
    await settle(fixture);

    expect(screen.page()?.name).toBe(HEALTHY.name);
    expect(find('.stale')).not.toBeNull();
  });

  it('draws only the actions the server offers and says why there are none', async () => {
    const { find } = await render({
      ...HEALTHY,
      actions: [],
      actionsReason: 'kube.workload.error.view_only',
    });

    expect(find('button.restart')).toBeNull();
    expect(find('button.go-back')).toBeNull();
    expect(find('.scale')).toBeNull();
    expect(find('.no-actions')?.textContent).toContain('kube.workload.error.view_only');
    expect(find('.place')?.textContent).toContain('production');
    expect(find('.ready')?.getAttribute('data-tone')).toBe('success');
    expect(find('phx-banner.wrong')).toBeNull();
  });

  it('names the trouble and opens the previous log of the crashed container', async () => {
    const { fixture, find, client, screen } = await render(TROUBLED);

    expect(find('.wrong .title')?.textContent).toContain('kube.workload.view.wrong.oomSince');
    find('button.open-logs')?.click();
    await settle(fixture);

    expect(screen.tab()).toBe('logs');
    expect(client.streams).toEqual([
      {
        func: WORKLOAD_LOG,
        params: { id: 'wl_1', pod: SICK_POD, container: 'checkout', previous: true },
      },
    ]);

    screen.selectTab(0);
    await settle(fixture);
    expect(client.feed(WORKLOAD_LOG).observed).toBe(false);
  });

  it('names the memory limit only of the container that ran out of it', async () => {
    const troubles = TROUBLED.troubles.map((trouble) => ({ ...trouble, container: 'proxy' }));
    const { find } = await render({ ...TROUBLED, troubles });

    expect(find('.wrong .title')?.textContent).toContain('kube.workload.view.wrong.oomUnknown');
  });

  it('shows who manages it and links only an https address, cut off from the panel', async () => {
    const { find } = await render(MANAGED);

    const link = find<HTMLAnchorElement>('a.open-git');
    expect(link?.getAttribute('href')).toBe('https://git.example.com/platform/clusters');
    expect(link?.rel).toBe('noopener noreferrer');
    expect(link?.target).toBe('_blank');
    expect(find('.manager')?.textContent).toContain('kube.workload.manager.flux');
    expect(find('.source .undone')?.textContent).toContain(
      'kube.workload.view.managed.undoesWithin',
    );
  });

  it.each([
    'http://git.example.com/platform/clusters',
    'ssh://git@git.example.com/platform/clusters',
    'https://token@git.example.com/platform/clusters',
    'javascript:alert(1)',
  ])('gives no link to %s and shows no credentials', async (address) => {
    const { find } = await render({
      ...MANAGED,
      manager: { ...MANAGED.manager!, address },
    });

    expect(find('a.open-git')).toBeNull();
    expect(find('[data-row="source"]')?.textContent).not.toContain('token@');
  });

  it('says honestly that the source was not fully read', async () => {
    const { find } = await render(PARTIAL);

    expect(find('.partial')?.textContent).toContain('kube.workload.source.partial');
    expect(find('keel-kube-card.source')).toBeNull();
  });

  it('says why nothing is told of a source in a namespace Keel does not read', async () => {
    setUp(MANAGER_LEFT_OUT, { messages: JSON.parse(readFileSync(EN, 'utf8')) as Messages });
    await TestBed.inject(KeelI18n).load('en');
    const { find } = await open(TestBed.createComponent(KubeWorkloadComponent));

    const card = find('.source')?.textContent;
    expect(card).toContain('Managed by Flux');
    expect(card).toContain('Keel is set not to read this namespace');
    expect(find('a.open-git')).toBeNull();
    expect(find('[data-row="source"]')).toBeNull();
  });

  it('sets the number of pods only when changed and managed only after a confirmation', async () => {
    const { fixture, find, client, confirm, screen } = await render(MANAGED, {
      answers: { [WORKLOAD_SCALE]: ok(DONE) },
    });
    const set = () => find<HTMLButtonElement>('button.apply');
    expect(set()).toBeNull();
    expect(find('.back-note')).toBeNull();

    screen.replicas.setValue(5);
    await settle(fixture);
    expect(set()?.disabled).toBe(false);
    expect(find('.back-note')).not.toBeNull();

    screen.replicas.setValue(5000);
    await settle(fixture);
    expect(set()).toBeNull();
    screen.replicas.setValue(5);

    confirm.mockResolvedValueOnce(false);
    await screen.scale();
    expect(client.callsOf(WORKLOAD_SCALE)).toHaveLength(0);

    await screen.scale();
    expect(client.callsOf(WORKLOAD_SCALE).map((call) => [call.params, call.options])).toEqual([
      [{ id: 'wl_1', replicas: 5, managed: true }, {}],
    ]);
  });

  it('asks again when the server finds a manager the page did not know', async () => {
    const { client, confirm, screen } = await render(HEALTHY, {
      answers: {
        [WORKLOAD_SCALE]: [
          failed({
            code: 'validation',
            key: 'kube.workload.error.managed',
            params: { manager: 'Flux', name: 'apps' },
          }),
          ok(DONE),
        ],
      },
    });
    screen.replicas.setValue(5);

    await screen.scale();

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(client.callsOf(WORKLOAD_SCALE).map((call) => call.params)).toEqual([
      { id: 'wl_1', replicas: 5, managed: false },
      { id: 'wl_1', replicas: 5, managed: true },
    ]);
  });

  it('confirms a restart, a return to a version and the removal of a pod', async () => {
    const { client, confirm, screen } = await render(HEALTHY, {
      answers: {
        [WORKLOAD_RESTART]: ok(DONE),
        [WORKLOAD_ROLLBACK]: ok(DONE),
        [WORKLOAD_POD_DELETE]: ok(DONE),
      },
    });

    await screen.restart();
    await screen.goBack(HEALTHY.versions[1]);
    await screen.deletePod(HEALTHY.pods[0]);

    expect(confirm).toHaveBeenCalledTimes(3);
    expect(client.callsOf(WORKLOAD_ROLLBACK)[0].params).toEqual({
      id: 'wl_1',
      number: 7,
      managed: false,
    });
    expect(client.callsOf(WORKLOAD_POD_DELETE)[0].params).toEqual({
      id: 'wl_1',
      pod: HEALTHY.pods[0].name,
      uid: HEALTHY.pods[0].uid,
    });
  });

  it('holds the button while an action runs and sends it once', async () => {
    const { fixture, find, client, screen } = await render(HEALTHY);
    client.holding = WORKLOAD_RESTART;

    const running = screen.restart();
    await settle(fixture);
    await screen.restart();

    expect(find<HTMLButtonElement>('button.restart')?.disabled).toBe(true);
    expect(client.callsOf(WORKLOAD_RESTART)).toHaveLength(1);
    client.respond(0, ok(DONE));
    await running;
    await settle(fixture);
    expect(find<HTMLButtonElement>('button.restart')?.disabled).toBe(false);
  });

  it.each([
    ['says so', false],
    ['never arrives', true],
  ])('tells a lost answer from an error when it %s', async (_, dropped) => {
    const { fixture, find, client, screen } = await render(HEALTHY, {
      answers: {
        [WORKLOAD_RESTART]: failed({ code: 'conflict', key: 'kube.workload.error.lost' }),
      },
    });
    client.dropping = dropped ? WORKLOAD_RESTART : null;

    await screen.restart();
    await settle(fixture);

    expect(find('.lost')?.textContent).toContain('kube.workload.error.lost');
    expect(find('.failed')).toBeNull();
    expect(client.callsOf(WORKLOAD_RESTART)).toHaveLength(1);
    expect(client.callsOf(WORKLOAD_GET)).toHaveLength(2);
  });

  it.each([
    [2, 'warning'],
    [0, 'danger'],
  ])('marks %s ready pods of 3 as %s', async (ready, tone) => {
    const { find } = await render({ ...TROUBLED, ready });

    expect(find('.ready')?.getAttribute('data-tone')).toBe(tone);
  });

  it.each([
    [['256Mi', '256Mi'], '212 of 512 MiB'],
    [['2Gi'], '212 MiB of 2 GiB'],
    [['256Mi', null], '212 MiB'],
    [['256Mi', '1e9'], '212 MiB'],
  ])('measures the memory of a pod against the limits %j', async (limits, text) => {
    const resources = limits.map((memoryLimit, index) => ({
      ...HEALTHY.resources[0],
      container: `c${index}`,
      memoryLimit,
    }));
    setUp(
      { ...HEALTHY, resources },
      { messages: JSON.parse(readFileSync(EN, 'utf8')) as Messages },
    );
    await TestBed.inject(KeelI18n).load('en');
    const { find } = await open(TestBed.createComponent(KubeWorkloadComponent));

    expect(find('[data-pod] .amount')?.textContent?.trim()).toBe(text);
    expect(find('[data-pod] .meter') !== null).toBe(text.includes(' of '));
  });

  it.each([
    [204, 'color_accent'],
    [205, 'color_warning'],
    [244, 'color_danger'],
  ])('fills the bar of %s of 256 MiB as %s', async (used, color) => {
    const pods = [{ ...HEALTHY.pods[0], memory: used * 1024 * 1024 }];
    const { find } = await render({ ...HEALTHY, pods });

    expect(find('[data-pod] .meter')?.classList).toContain(color);
  });

  it('orders the columns of the pods and the parts of the overview', async () => {
    const { element } = await render({ ...MANAGED, podsTotal: 30 });
    const texts = (selector: string) =>
      [...element.querySelectorAll(selector)].map((found) => found.textContent?.trim());

    expect(texts('keel-kube-pods th')).toEqual(
      ['pod', 'state', 'node', 'age', 'cpu', 'memory', 'restarts'].map(
        (column) => `kube.workload.view.pods.${column}`,
      ),
    );
    expect(
      [...element.querySelectorAll('.wrong, keel-kube-card')].map((part) => part.classList[0]),
    ).toEqual(['wrong', 'pods', 'events', 'spec', 'source']);
    expect(texts('.spec dd').length).toBeGreaterThan(0);
    expect(element.querySelector('button.open-pods')).not.toBeNull();
  });

  it('tells the type of an event', async () => {
    const { element } = await render(TROUBLED);

    const state = element.querySelector('keel-kube-event-table .state');
    expect(state?.textContent).toContain('kube.event.status.warning');
    expect(state?.getAttribute('data-tone')).toBe('warning');
  });

  it('holds the actions of a silent cluster until it answers again', async () => {
    const quiet = { ...SILENT, versions: HEALTHY.versions };
    const { fixture, element, find, screen } = await render(quiet, {
      answers: { [WORKLOAD_GET]: [ok(quiet), ok(HEALTHY)] },
    });
    const off = () =>
      ['button.restart', 'button.go-back', 'phx-number-field input', 'button.apply'].map(
        (selector) => find<HTMLButtonElement>(selector)?.disabled,
      );
    screen.replicas.setValue(5);
    await settle(fixture);

    expect(element.querySelectorAll('.column')).toHaveLength(1);
    expect(off()).toEqual([true, true, undefined, undefined]);

    screen.replicas.markAsDirty();
    screen.load();
    await settle(fixture);

    expect(element.querySelectorAll('.column')).toHaveLength(2);
    expect(off()).toEqual([false, false, false, false]);
  });

  it('keeps the last known of a silent cluster and the reason of an unread part', async () => {
    const silent = await render(SILENT);
    expect(silent.find('.silent')).not.toBeNull();
    expect(silent.find('.ready')?.textContent).toContain('kube.workload.view.ready');
    expect(silent.find('keel-kube-card.pods')).toBeNull();
    expect(silent.find('keel-kube-card.spec')).not.toBeNull();
    TestBed.resetTestingModule();

    const partial = await render(PARTIAL);
    expect(partial.find('.events .unread')).not.toBeNull();
    expect(partial.find('.spec .unread')).not.toBeNull();
    expect(partial.element.querySelectorAll('[data-pod]')).toHaveLength(3);
  });

  it('reads again on a change of data, drops a late answer and keeps the typed number', async () => {
    const { fixture, client, events, screen } = await render(HEALTHY);
    client.holding = WORKLOAD_GET;
    screen.replicas.setValue(9);
    screen.replicas.markAsDirty();

    screen.load();
    screen.load();
    client.respond(1, ok({ ...HEALTHY, ready: 2, replicas: 4 }));
    client.respond(0, ok({ ...HEALTHY, ready: 1 }));
    await settle(fixture);
    expect(screen.page()?.ready).toBe(2);
    expect(screen.replicas.value).toBe(9);

    events.next({ type: 'kube.workload.changed' } as KeelEvent);
    await new Promise((done) => setTimeout(done, 300));
    expect(client.held).toHaveLength(3);
  });

  it('reads every 10 s while the workload is not ready and the window is seen', fakeAsync(() => {
    const busy: WorkloadPage = { ...HEALTHY, status: 'progress' };
    const { client } = setUp(busy, { answers: { [WORKLOAD_GET]: [ok(busy), ok(HEALTHY)] } });
    const seen = jest.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
    const fixture = TestBed.createComponent(KubeWorkloadComponent);
    const reads = () => client.callsOf(WORKLOAD_GET).length;

    tick(POLL_MS);
    expect(reads()).toBe(1);
    seen.mockReturnValue('visible');
    tick(POLL_MS);
    expect(reads()).toBe(2);
    tick(POLL_MS);
    expect(reads()).toBe(2);
    fixture.destroy();
  }));

  it('reconnects a broken log with a growing pause, without lines twice', async () => {
    const { client, screen, fixture } = await render(ONE_POD, {
      descriptors: [{ name: WORKLOAD_LOG } as Descriptor],
    });
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client.feed(WORKLOAD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    const phase = () => {
      fixture.detectChanges();
      return fixture.nativeElement
        .querySelector('phx-log-view [data-phase]')
        ?.getAttribute('data-phase');
    };
    client.feed(WORKLOAD_LOG).error(new Error('closed'));
    await jest.advanceTimersByTimeAsync(0);
    expect(phase()).toBe('live');
    expect(client.streams).toHaveLength(2);
    expect(client.streams[1].params).toMatchObject({ since: '2026-12-25T17:00:00.000Z' });

    client.feed(WORKLOAD_LOG).error(new Error('closed'));
    expect(phase()).toBe('waiting');
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);
    expect(client.streams).toHaveLength(3);

    client.feed(WORKLOAD_LOG).error(new Error('closed'));
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);
    expect(client.streams).toHaveLength(3);
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);
    expect(client.streams).toHaveLength(4);
    jest.useRealTimers();
  });

  it('does not reconnect after a refusal of the right', async () => {
    const { client, screen, fixture, find } = await render(ONE_POD);
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client.feed(WORKLOAD_LOG).error(new Error('closed'));
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS * 4);
    fixture.detectChanges();

    expect(client.streams).toHaveLength(1);
    expect(find('.refused .why')?.textContent).toContain('keel.error.function_not_found');
    jest.useRealTimers();
  });

  it('shows the reason the server sent for the end of a log', async () => {
    const { client, screen, fixture, find } = await render(ONE_POD);
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client
      .feed(WORKLOAD_LOG)
      .next({ at: null, level: 'error', text: 'The log ended: the cluster is gone' });
    client.feed(WORKLOAD_LOG).complete();
    fixture.detectChanges();

    expect(find('.ended')?.textContent).toContain('the cluster is gone');
    jest.useRealTimers();
  });

  it('draws the log in the time zone of the person and reads a chosen period', async () => {
    const { client, screen, fixture, find } = await render(ONE_POD);
    jest.spyOn(TestBed.inject(KeelDates), 'zone').mockReturnValue('Asia/Tokyo');
    screen.selectTab(2);
    await settle(fixture);
    const drawn = async () => {
      await new Promise((done) => setTimeout(done, 50));
      await settle(fixture);
    };

    client.feed(WORKLOAD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    await drawn();
    expect(find('phx-log-view .log__time')?.textContent).toBe('02:00:00');

    fixture.debugElement
      .query(By.css('phx-select.log__period'))
      .triggerEventHandler('change', 'hour');
    await drawn();
    expect(client.streams).toHaveLength(2);
    expect(client.streams[1].params).toMatchObject({ since: expect.any(String) });
  });

  it('draws a line of the cluster as text', async () => {
    const { client, screen, fixture, element } = await render(ONE_POD);
    screen.selectTab(2);
    await settle(fixture);

    client
      .feed(WORKLOAD_LOG)
      .next({ at: null, level: 'info', text: '<img src=x onerror="alert(1)">' });
    await new Promise((done) => setTimeout(done, 50));
    await settle(fixture);

    expect(element.querySelector('phx-log-view img')).toBeNull();
    expect(element.querySelector('phx-log-view .log__text')?.textContent).toContain('<img src=x');
  });

  it('follows every pod from the start and keeps that choice when one is left', async () => {
    const left: WorkloadPage = { ...ONE_POD, podsTotal: 30 };
    const { client, screen, fixture, find } = await render(HEALTHY, {
      answers: { [WORKLOAD_GET]: [ok(HEALTHY), ok(left)] },
    });
    screen.selectTab(2);
    await settle(fixture);

    expect(screen.choice()).toEqual({ pod: null, container: 'checkout', previous: false });
    expect(client.streams.map((stream) => stream.params)).toEqual(
      HEALTHY.pods.map(({ name }) => ({
        id: 'wl_1',
        pod: name,
        container: 'checkout',
        previous: false,
        tail: 500,
      })),
    );
    expect(find('.some')).toBeNull();

    screen.load();
    await settle(fixture);

    expect(screen.choice()?.pod).toBeNull();
    expect(client.streams).toHaveLength(3);
    expect(find('.some')?.textContent).toContain('kube.workload.view.logs.some');
    screen.selectTab(0);
    await settle(fixture);
    expect(client.feed(WORKLOAD_LOG).observed).toBe(false);
  });

  it('opens the log of the only pod by its name', async () => {
    const { client, screen, fixture } = await render(ONE_POD);
    screen.selectTab(2);
    await settle(fixture);

    expect(screen.choice()?.pod).toBe(HEALTHY.pods[0].name);
    expect(client.streams.map((stream) => stream.params)).toEqual([
      { id: 'wl_1', pod: HEALTHY.pods[0].name, container: 'checkout', previous: false },
    ]);
  });

  it('reads the previous run only of the pods that restarted', async () => {
    const { client, screen, fixture, find } = await render(TROUBLED);
    screen.selectTab(2);
    await settle(fixture);
    const before = client.streams.length;
    expect(find('.previous')).not.toBeNull();

    screen.choice.set({ pod: null, container: 'checkout', previous: true });
    await settle(fixture);

    expect(client.streams.slice(before).map((stream) => stream.params)).toEqual([
      { id: 'wl_1', pod: SICK_POD, container: 'checkout', previous: true },
    ]);
  });

  it('opens the quiet stream of one of all pods again', async () => {
    const { client, screen, fixture } = await render(HEALTHY);
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client.feed(WORKLOAD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(WORKLOAD_LOG).next({ at: null, level: 'debug', text: 'quiet' });
    client.feed(WORKLOAD_LOG).complete();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);

    expect(client.streams).toHaveLength(4);
    expect(client.streams[3].params).toMatchObject({
      pod: HEALTHY.pods[2].name,
      since: '2026-12-25T17:00:00.000Z',
    });
    expect(client.callsOf(WORKLOAD_GET)).toHaveLength(1);
    jest.useRealTimers();
  });

  it('opens the ended stream again while the container still runs', async () => {
    const { client, screen, fixture } = await render(HEALTHY);
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client.feed(WORKLOAD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(WORKLOAD_LOG).complete();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);

    expect(client.streams).toHaveLength(4);
    expect(client.streams[3].params).toMatchObject({
      pod: HEALTHY.pods[2].name,
      since: '2026-12-25T17:00:00.000Z',
    });
    jest.useRealTimers();
  });

  it.each([
    ['Deployment', 4],
    ['Job', 3],
  ])('after an ended container of a %s has %i streams', async (kind, streams) => {
    const done = HEALTHY.pods.map((pod) => ({
      ...pod,
      containers: pod.containers.map((container) => ({ ...container, state: 'ended' as const })),
    }));
    const { client, screen, fixture } = await render({ ...HEALTHY, kind, pods: done });
    screen.selectTab(2);
    await settle(fixture);
    jest.useFakeTimers();

    client.feed(WORKLOAD_LOG).complete();
    await jest.advanceTimersByTimeAsync(RECONNECT_MAX_MS);

    expect(client.streams).toHaveLength(streams);
    jest.useRealTimers();
  });
});
