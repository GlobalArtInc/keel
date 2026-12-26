import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelEvents, KeelRestart } from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation, KeelTasks } from '@globalart/keel/renderer';
import { KeelMockClient, readDump } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { CONTAINER_GET, CONTAINER_LOGS, type ContainerPage } from './container';
import { ContainersContainerComponent } from './container.component';
import { FOREIGN, HEALTHY, SILENT, VIOLATOR } from './container.fixtures';
import { RECONNECT_MIN_MS } from './follow-log';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const STOP = 'containers.container.stop';
const TASK = { task: { id: 't1' }, operation: 'o1', name: 'shop-api', server: 'app-1' };

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-containers' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(page: ContainerPage, confirmed = true, later: ContainerPage[] = []) {
  const described = readDump(DUMP, 'admin').descriptors.filter((entry) =>
    entry.name.startsWith('containers.container.'),
  );
  const logs = { ...described[0], name: CONTAINER_LOGS, ui: null };
  const client = new KeelMockClient({
    answers: { [CONTAINER_GET]: [page, ...later].map(ok), [STOP]: ok(TASK) },
    descriptors: [...described, logs],
  });
  const follow = jest.fn(() => Promise.resolve(ok({})));
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: new Subject<KeelEvent>() } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: { follow } },
      { provide: KeelNavigation, useValue: { leave: jest.fn() } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } },
    ],
  });
  const confirm = jest
    .spyOn(TestBed.inject(PhxConfirmService), 'open')
    .mockReturnValue({ afterClosed: Promise.resolve({ confirmed }) } as never);
  const fixture = TestBed.createComponent(ContainersContainerComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const offered = () =>
    [...element.querySelectorAll('.buttons button')].map((button) =>
      button.getAttribute('data-action'),
    );
  return { client, confirm, follow, fixture, element, find, offered };
}

async function openLog(first: ContainerPage = HEALTHY, later: ContainerPage[] = []) {
  const page = await render(first, true, later);
  page.fixture.componentInstance.selectTab(1);
  await settle(page.fixture);
  const rows = () => [...page.element.querySelectorAll('keel-log .row')];
  const phase = () => page.find('keel-log [data-phase]')?.getAttribute('data-phase');
  const drawn = async () => {
    await new Promise((done) => setTimeout(done, 50));
    await settle(page.fixture);
  };
  return { ...page, rows, phase, drawn };
}

describe('the page of a container', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('draws the buttons the server offers and no others', async () => {
    const { offered } = await render(HEALTHY);
    expect(offered()).toEqual(['restart', 'stop', 'update', 'remove']);
  });

  it('acts through the function of the list after its confirmation and follows the task', async () => {
    const { client, confirm, follow, fixture, find } = await render(HEALTHY);
    find('[data-action="stop"]')?.click();
    await settle(fixture);

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(client.callsOf(STOP).map((call) => call.params)).toEqual([{ id: HEALTHY.id }]);
    expect(follow).toHaveBeenCalledWith(TASK, expect.anything());
    expect(client.callsOf(CONTAINER_GET)).toHaveLength(2);
  });

  it('does nothing when the confirmation is declined', async () => {
    const { client, fixture, find } = await render(HEALTHY, false);
    find('[data-action="stop"]')?.click();
    await settle(fixture);
    expect(client.callsOf(STOP)).toEqual([]);
  });

  it('shows variables with their values and secrets by name only', async () => {
    const { find } = await render(HEALTHY);
    expect(find('.variables')?.textContent).toContain('LOG_LEVEL');
    expect(find('.variables')?.textContent).toContain('info');
    expect(find('.secrets')?.textContent).toContain('DB_PASSWORD');
    expect(find('.secrets')?.textContent).toContain('containers.container.view.secrets.hidden');
    expect(find('.reach')?.textContent).toContain('containers.container.view.address.panel');
  });

  it('says that the processor is still counted only while the container runs', async () => {
    const { find } = await render({ ...HEALTHY, cpu: null });
    expect(find('.limits')?.textContent).toContain('containers.container.view.limits.cpu');
    expect(find('.limits')?.textContent).toContain('…');
    TestBed.resetTestingModule();

    const stopped = await render({ ...HEALTHY, status: 'stopped', isRunning: false, cpu: null });
    expect(stopped.find('.limits')?.textContent).not.toContain(
      'containers.container.view.limits.cpu',
    );
  });

  it('shows a value of a variable as text and never as markup', async () => {
    const value = '<img src=x onerror="alert(1)">';
    const { find } = await render({ ...HEALTHY, variables: [{ name: 'BAIT', value }] });
    expect(find('.variables')?.textContent).toContain(value);
    expect(find('.variables img')).toBeNull();
  });

  it('says since when a silent server is not heard and skips what it did not send', async () => {
    const { find, offered } = await render(SILENT);
    expect(find('.silent')?.textContent).toContain('containers.container.view.stale');
    expect(find('.health')).toBeNull();
    expect(find('.variables')).toBeNull();
    expect(find('.reach')?.textContent?.trim()).toBe('');
    expect(offered()).toEqual([]);
  });

  it('gives a foreign container its note and mounts and no description', async () => {
    const { element, find } = await render(FOREIGN);
    const reach = [...element.querySelectorAll('.reach')].map((cell) => cell.textContent?.trim());
    expect(reach).toEqual(
      ['server', 'internet', 'internet', 'internet'].map(
        (who) => `containers.container.view.address.${who}`,
      ),
    );
    expect(find('.note')?.textContent).toContain('Not created by Keel');
    expect(find('.address')?.textContent).toContain('[::]:2222');
    expect(find('.volumes')?.textContent).toContain('/srv/gitea');
    expect(find('.variables')).toBeNull();
    expect(find('.secrets')).toBeNull();
  });

  it('gives a violator its reason and mounts and no description', async () => {
    const { find } = await render(VIOLATOR);
    expect(find('.note')?.textContent).toContain('It runs with all the rights of the server');
    expect(find('.volumes')?.textContent).toContain('site/uploads');
    expect(find('.variables')).toBeNull();
    expect(find('.secrets')).toBeNull();
  });

  it('draws the log with the error output marked and holds it on pause', async () => {
    const { client, find, rows, drawn } = await openLog();
    expect(client.streams.map((stream) => stream.params)).toEqual([{ id: HEALTHY.id }]);
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:01Z', level: 'error', text: 'boom' });
    await drawn();
    expect(rows()).toHaveLength(2);
    expect(rows()[0].classList).not.toContain('row_error');
    expect(rows()[1].classList).toContain('row_error');

    find('keel-log [data-action="pause"]')?.click();
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:02Z', level: 'info', text: 'two' });
    await drawn();
    expect(rows()).toHaveLength(2);
  });

  it('says why a log broke and asks again from the last line', async () => {
    const { client, find, fixture, rows } = await openLog();
    jest.useFakeTimers();
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(CONTAINER_LOGS).next({ level: 'warn', text: 'The log ended: no answer' });
    client.feed(CONTAINER_LOGS).complete();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);
    fixture.detectChanges();

    expect(find('.notice.ended')?.textContent).toContain('The log ended: no answer');
    expect(client.streams).toHaveLength(2);
    expect(client.streams[1].params).toEqual({
      id: HEALTHY.id,
      since: '2026-12-25T17:00:00.000Z',
    });
    expect(rows().some((row) => row.textContent?.includes('The log ended'))).toBe(false);
  });

  it('ends with the log of a stopped container and does not ask again', async () => {
    const stopped: ContainerPage = { ...HEALTHY, status: 'stopped', isRunning: false };
    const { client, find, fixture, phase } = await openLog(stopped);
    jest.useFakeTimers();
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'bye' });
    client.feed(CONTAINER_LOGS).complete();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS * 4);
    fixture.detectChanges();

    expect(phase()).toBe('ended');
    expect(find('keel-log [data-action="retry"]')).toBeNull();
    expect(client.streams).toHaveLength(1);
  });

  it('offers to ask again for an ended log of a container that runs', async () => {
    const { client, find, phase, drawn } = await openLog();
    client.feed(CONTAINER_LOGS).complete();
    await drawn();
    find('keel-log [data-action="retry"]')?.click();
    await drawn();

    expect(client.streams).toHaveLength(2);
    expect(phase()).toBe('live');
  });

  it('goes on with the log, its lines and its pause when a stopped container is started', async () => {
    const stopped: ContainerPage = { ...HEALTHY, status: 'stopped', isRunning: false };
    const { client, find, fixture, rows, phase, drawn } = await openLog(HEALTHY, [
      stopped,
      HEALTHY,
    ]);
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    await drawn();
    find('keel-log [data-action="pause"]')?.click();
    client.feed(CONTAINER_LOGS).complete();
    fixture.componentInstance.refresh();
    await drawn();
    expect(phase()).toBe('ended');
    expect(client.streams).toHaveLength(1);

    fixture.componentInstance.refresh();
    await drawn();
    expect(phase()).toBe('live');
    expect(client.streams[1].params).toEqual({
      id: HEALTHY.id,
      since: '2026-12-25T17:00:00.000Z',
    });
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:05:00Z', level: 'info', text: 'two' });
    await drawn();
    expect(rows()).toHaveLength(1);

    find('keel-log [data-action="pause"]')?.click();
    await drawn();
    expect(rows()).toHaveLength(2);
  });

  it('reads the log of the container that replaced the one it read', async () => {
    const replaced: ContainerPage = { ...HEALTHY, engineId: 'a0b1c2d3e4f5' };
    const { client, drawn } = await openLog(HEALTHY, [replaced]);
    client.feed(CONTAINER_LOGS).next({ level: 'warn', text: 'The container was replaced' });
    client.feed(CONTAINER_LOGS).complete();
    await drawn();

    expect(client.streams).toHaveLength(2);
    expect(client.streams[1].params).toEqual({ id: HEALTHY.id });
  });

  it('stops asking for the log of a container that left the server and says why', async () => {
    const gone: ContainerPage = { ...HEALTHY, engineId: null, isRunning: false };
    const { client, fixture, find, phase } = await openLog(HEALTHY, [gone]);
    jest.useFakeTimers();
    client.feed(CONTAINER_LOGS).error(new Error('the stream closed'));
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS * 4);
    fixture.detectChanges();

    expect(phase()).toBe('ended');
    expect(find('.notice.ended')?.textContent).toContain('containers.container.view.log.gone');
    expect(client.streams).toHaveLength(1);
  });

  it('offers all lines of the log and its error output alone once there is one', async () => {
    const { client, find, drawn } = await openLog();
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    await drawn();
    expect(find('keel-log .levels')).toBeNull();

    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:01Z', level: 'error', text: 'boom' });
    await drawn();
    const choices = [...(find('keel-log .levels')?.querySelectorAll('[role="radio"]') ?? [])];
    expect(choices.map((choice) => choice.textContent?.trim())).toEqual([
      'keel.log.level.all',
      'keel.log.level.error',
    ]);
  });
});
