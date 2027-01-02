import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router, provideRouter } from '@angular/router';
import {
  KEEL_READY_PROBE,
  KEEL_WEB_SOCKET,
  KeelClient,
  KeelDates,
  KeelEvents,
  KeelRestart,
} from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import {
  KEEL_VIEW_CONTEXT,
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelTasks,
} from '@globalart/keel/renderer';
import { KEEL_TERMINAL_ENGINE } from '@globalart/keel/terminal';
import {
  KeelMockClient,
  errorEnvelope,
  pageEnvelope,
  readDump,
  type CannedAnswer,
} from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { ContainersAddressComponent } from './address.component';
import {
  CONTAINER_GET,
  CONTAINER_LOGS,
  CONTAINER_TERMINAL,
  FILE_LIST,
  PORT_LIST,
  PUBLICATION_LIST,
  type ContainerPage,
  type PortRow,
  type PublicationRow,
} from './container';
import { ContainersContainerComponent } from './container.component';
import {
  EXPOSED,
  EXPOSED_PORT_ROW,
  EXPOSED_ROW,
  FILED,
  FOREIGN,
  HEALTHY,
  HOSTING_OFF_ROWS,
  LOCAL_PORT_ROW,
  NO_PORTS,
  OPEN_FILE_ROW,
  OWNED,
  PENDING_ROW,
  PUBLISHED_PORT_ROW,
  PUBLISHED_ROW,
  REMOVE_PUBLISHED,
  REMOVE_UNPUBLISHED,
  SECRET_FILE_ROW,
  SHOP,
  SILENT,
  TERMINAL_OFFERED,
  TERMINAL_REFUSED,
  UNPUBLISHED_ROW,
  VIOLATOR,
  WAITING_ROW,
} from './container.fixtures';
import { RECONNECT_MIN_MS } from './follow-log';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const STOP = 'containers.container.stop';
const UNPUBLISH = 'containers.publication.delete';
const REMOVE = 'containers.container.remove';
const REMOVE_PREVIEW = 'containers.container.remove.preview';
const PORT_ADD = 'containers.container.port.add';
const PORT_CLOSE = 'containers.container.port.close';
const PORT_REMOVE = 'containers.container.port.remove';
const FILE_ADD = 'containers.container.file.add';
const FILE_EDIT = 'containers.container.file.edit';
const FILE_REMOVE = 'containers.container.file.remove';
const TASK = { task: { id: 't1' }, operation: 'o1', name: 'shop-api', server: 'app-1' };
const TERMINAL_TAB = 2;
const TICKET = {
  ticket: 'ab'.repeat(32),
  path: '/api/v1/pipe',
  expiresAt: '2026-12-25T10:00:30.000Z',
};

class FakeSocket extends EventTarget {
  binaryType = 'blob';
  readonly closedWith: (number | undefined)[] = [];

  send(): void {
    return;
  }

  close(code?: number): void {
    this.closedWith.push(code);
  }

  accept(): void {
    this.dispatchEvent(new Event('open'));
  }
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-containers' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

interface Published {
  list: CannedAnswer;
  ports?: CannedAnswer;
}

interface Filed {
  list: CannedAnswer;
  readOnly?: boolean;
}

interface CertificateCase {
  change: Partial<PublicationRow>;
  text: string;
  warned: boolean;
}

async function render(
  page: ContainerPage,
  confirmed = true,
  later: ContainerPage[] = [],
  publications: Published | null = null,
  removal = REMOVE_UNPUBLISHED,
  files: Filed = { list: pageEnvelope([]) },
) {
  const dumped = readDump(DUMP, 'admin').descriptors;
  const described = dumped
    .filter((entry) => entry.name.startsWith('containers.container.'))
    .map((entry) =>
      files.readOnly && entry.name === FILE_LIST && entry.ui
        ? { ...entry, ui: { ...entry.ui, actions: [] } }
        : entry,
    );
  const listed = dumped.filter((entry) => entry.name === PUBLICATION_LIST);
  const logs = { ...described[0], name: CONTAINER_LOGS, ui: null };
  const client = new KeelMockClient({
    answers: {
      [CONTAINER_GET]: [page, ...later].map(ok),
      [STOP]: ok(TASK),
      [UNPUBLISH]: ok({}),
      [REMOVE]: ok(TASK),
      [REMOVE_PREVIEW]: ok(removal),
      ...(publications && { [PUBLICATION_LIST]: publications.list }),
      ...(publications?.ports && { [PORT_LIST]: publications.ports }),
      [PORT_CLOSE]: ok(TASK),
      [PORT_REMOVE]: ok(TASK),
      [FILE_LIST]: files.list,
      [FILE_REMOVE]: ok(TASK),
    },
    descriptors: [...described, logs, ...(publications ? listed : [])],
  });
  const events = new Subject<KeelEvent>();
  const screen = jest.fn(() => Promise.resolve(true));
  const leave = jest.fn();
  const follow = jest.fn(() => Promise.resolve(ok({})));
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([{ path: '**', children: [] }]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: { follow } },
      { provide: KeelNavigation, useValue: { leave, screen } },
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
  return { client, confirm, events, follow, leave, screen, fixture, element, find, offered };
}

function renderShop(list: CannedAnswer, later: ContainerPage[] = []) {
  return render(SHOP, true, later, { list });
}

function renderPorts(page: ContainerPage, ports: PortRow[], publications: PublicationRow[] = []) {
  return render(page, true, [], {
    list: pageEnvelope(publications),
    ports: pageEnvelope(ports),
  });
}

function renderFiles(page: ContainerPage, list: CannedAnswer, readOnly = false) {
  return render(page, true, [], null, REMOVE_UNPUBLISHED, { list, readOnly });
}

async function fileMenuOf(
  fixture: ComponentFixture<unknown>,
  element: HTMLElement,
  name: string,
): Promise<(string | null)[]> {
  element.querySelector<HTMLElement>(`.files tr[data-file="${name}"] button.more`)?.click();
  await settle(fixture);
  return [...document.querySelectorAll('.cdk-overlay-container phx-dropdown-item')].map((item) =>
    item.getAttribute('data-action'),
  );
}

async function menuOf(
  fixture: ComponentFixture<unknown>,
  element: HTMLElement,
  port: string,
): Promise<string[]> {
  portRow(element, port).querySelector<HTMLElement>('button.more')?.click();
  await settle(fixture);
  return [...document.querySelectorAll('.cdk-overlay-container phx-dropdown-item')].map(
    (item) => `${item.getAttribute('data-of')}.${item.getAttribute('data-action')}`,
  );
}

function portRow(element: HTMLElement, port: string): HTMLElement {
  const row = element.querySelector<HTMLElement>(`.address tr[data-port="${port}"]`);
  if (row === null) {
    throw new Error(`the card has no row of ${port}`);
  }
  return row;
}

function menuItem(action: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(
    `.cdk-overlay-container phx-dropdown-item[data-action="${action}"]`,
  );
}

async function openLog(first: ContainerPage = HEALTHY, later: ContainerPage[] = []) {
  const page = await render(first, true, later);
  page.fixture.componentInstance.selectTab(1);
  await settle(page.fixture);
  const rows = () => [...page.element.querySelectorAll('phx-log-view .log__row')];
  const phase = () => page.find('phx-log-view [data-phase]')?.getAttribute('data-phase');
  const drawn = async () => {
    await new Promise((done) => setTimeout(done, 50));
    await settle(page.fixture);
  };
  return { ...page, rows, phase, drawn };
}

async function renderTerminal(page: ContainerPage = TERMINAL_OFFERED) {
  const dialled: FakeSocket[] = [];
  const confirmDiscard = jest.fn().mockResolvedValue(false);
  TestBed.configureTestingModule({
    providers: [
      { provide: KEEL_TERMINAL_ENGINE, useValue: () => new Promise<never>(() => undefined) },
      { provide: KEEL_READY_PROBE, useValue: () => Promise.resolve(true) },
      {
        provide: KEEL_WEB_SOCKET,
        useValue: () => {
          const socket = new FakeSocket();
          dialled.push(socket);
          return socket as unknown as WebSocket;
        },
      },
      { provide: KEEL_WORKSPACE, useValue: { refreshes: new Subject<void>(), confirmDiscard } },
    ],
  });
  const rendered = await render(page);
  rendered.client.answer(CONTAINER_TERMINAL, ok(TICKET));
  const { fixture, element, find } = rendered;
  const tabs = () => element.querySelectorAll('[role="tab"]').length;
  const openTab = async (index: number) => {
    fixture.componentInstance.selectTab(index);
    await settle(fixture);
  };
  const openSession = async () => {
    await openTab(TERMINAL_TAB);
    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);
    dialled[0].accept();
    await settle(fixture);
  };
  const reread = async (answer: Envelope) => {
    rendered.client.answer(CONTAINER_GET, answer);
    fixture.componentInstance.refresh();
    await settle(fixture);
  };
  return { ...rendered, dialled, confirmDiscard, tabs, openTab, openSession, reread };
}

describe('the page of a container', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('keeps one header in front of the tabs', async () => {
    const { element, find, fixture } = await render(HEALTHY);
    const header = find('phx-page-header');
    fixture.componentInstance.selectTab(1);
    await settle(fixture);

    expect(element.querySelectorAll('phx-page-header')).toHaveLength(1);
    expect(find('phx-page-header')).toBe(header);
    expect(header?.nextElementSibling).toBe(find('phx-tab-group'));
    expect(header?.classList).toContain('tabbed');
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

  it('shows both domains of a published container and deletes it with the website', async () => {
    const { client, confirm, fixture, find } = await render(
      HEALTHY,
      true,
      [],
      null,
      REMOVE_PUBLISHED,
    );
    find('[data-action="remove"]')?.click();
    await settle(fixture);

    const domains = expect.stringContaining('admin.example.com, shop.example.com');
    expect(confirm).toHaveBeenCalledWith(expect.objectContaining({ banner: domains }));
    expect(client.callsOf(REMOVE).map((call) => call.params)).toEqual([
      { id: HEALTHY.id, unpublish: true },
    ]);
  });

  it('deletes an unpublished container without a banner and without unpublish', async () => {
    const { client, confirm, fixture, find } = await render(HEALTHY);
    find('[data-action="remove"]')?.click();
    await settle(fixture);

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(confirm).not.toHaveBeenCalledWith(
      expect.objectContaining({ banner: expect.anything() }),
    );
    expect(client.callsOf(REMOVE).map((call) => call.params)).toEqual([{ id: HEALTHY.id }]);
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
    expect(rows()[0].classList).not.toContain('log__row_error');
    expect(rows()[1].classList).toContain('log__row_error');

    find('phx-log-view [data-action="pause"]')?.click();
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

  it('brings back a log that broke while live without saying so', async () => {
    const { client, rows, phase, drawn } = await openLog();
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(CONTAINER_LOGS).error(new Error('the stream closed'));
    await drawn();
    expect(client.streams[1].params).toEqual({
      id: HEALTHY.id,
      since: '2026-12-25T17:00:00.000Z',
    });

    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:01Z', level: 'info', text: 'two' });
    await drawn();

    expect(phase()).toBe('live');
    expect(rows()).toHaveLength(2);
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
    expect(find('phx-log-view [data-action="retry"]')).toBeNull();
    expect(client.streams).toHaveLength(1);
  });

  it('offers to ask again for an ended log of a container that runs', async () => {
    const { client, find, phase, drawn } = await openLog();
    client.feed(CONTAINER_LOGS).complete();
    await drawn();
    find('phx-log-view [data-action="retry"]')?.click();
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
    find('phx-log-view [data-action="pause"]')?.click();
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

    find('phx-log-view [data-action="pause"]')?.click();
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
    expect(find('phx-log-view .log__levels')).toBeNull();

    client.feed(CONTAINER_LOGS).next({ at: '2026-12-25T17:00:01Z', level: 'error', text: 'boom' });
    await drawn();
    const choices = [
      ...(find('phx-log-view .log__levels')?.querySelectorAll('[role="radio"]') ?? []),
    ];
    expect(choices.map((choice) => choice.textContent?.trim())).toEqual(['All levels', 'Errors']);
  });

  it('draws the log in the time zone of the person and reads a chosen period', async () => {
    const page = await render(HEALTHY);
    jest.spyOn(TestBed.inject(KeelDates), 'zone').mockReturnValue('Asia/Tokyo');
    page.fixture.componentInstance.selectTab(1);
    await settle(page.fixture);
    const drawn = async () => {
      await new Promise((done) => setTimeout(done, 50));
      await settle(page.fixture);
    };

    page.client
      .feed(CONTAINER_LOGS)
      .next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    await drawn();
    expect(page.find('phx-log-view .log__time')?.textContent).toBe('02:00:00');

    page.fixture.debugElement
      .query(By.css('phx-select.log__period'))
      .triggerEventHandler('change', 'hour');
    await drawn();
    expect(page.client.streams[1].params).toEqual({ id: HEALTHY.id, since: expect.any(String) });
  });

  it('keeps the card of addresses as it was without the function of publications', async () => {
    const { element, find } = await render(SHOP);
    expect(element.querySelectorAll('.address th')).toHaveLength(3);
    expect(find('.address button[data-action]')).toBeNull();
    expect(find('.address .unread')).toBeNull();
  });

  it('keeps the card as it was when the person may not read publications', async () => {
    const refused = errorEnvelope({ code: 'forbidden', key: 'keel.error.forbidden' });
    const { element, find } = await renderShop(refused);
    expect(element.querySelectorAll('.address th')).toHaveLength(3);
    expect(find('.address .unread')).toBeNull();
  });

  it('links a published port to its domain and offers to publish the other one', async () => {
    const { client, element } = await renderShop(pageEnvelope([PUBLISHED_ROW, UNPUBLISHED_ROW]));
    expect(client.callsOf(PUBLICATION_LIST).map((call) => call.params)).toEqual([
      { page: 1, pageSize: 200, scope: { container: SHOP.id } },
    ]);

    const published = portRow(element, '8080/tcp');
    const link = published.querySelector('a.domain');
    expect(link?.getAttribute('href')).toBe('https://api.example.com');
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener');
    expect(published.textContent).toContain('containers.container.view.address.certificateUntil');
    expect(published.querySelector('[data-action="publish"]')).toBeNull();
    expect(published.querySelector('button.more')).not.toBeNull();

    const other = portRow(element, '9090/tcp');
    expect(other.textContent).toContain('containers.container.view.address.server');
    expect(other.querySelector('[data-action="publish"]')).not.toBeNull();
    expect(other.querySelector('button.more')).toBeNull();
  });

  it('shows the domain at the loopback address and the other address as it is', async () => {
    const page: ContainerPage = {
      ...SHOP,
      ports: [
        {
          address: '203.0.113.10',
          serverPort: 8080,
          containerPort: '8080/tcp',
          reach: 'internet',
          forWebsites: false,
        },
        {
          address: '127.0.0.1',
          serverPort: 8080,
          containerPort: '8080/tcp',
          reach: 'server',
          forWebsites: true,
        },
      ],
    };
    const { element } = await render(page, true, [], { list: pageEnvelope([PUBLISHED_ROW]) });
    const [outside, loopback] = [
      ...element.querySelectorAll<HTMLElement>('.address tr[data-port="8080/tcp"]'),
    ];
    expect(outside.textContent).toContain('containers.container.view.address.internet');
    expect(outside.querySelector('a.domain')).toBeNull();
    expect(outside.querySelector('button')).toBeNull();
    expect(loopback.querySelector('a.domain')?.getAttribute('href')).toBe(
      'https://api.example.com',
    );
    expect(loopback.querySelector('[data-action="publish"]')).toBeNull();
    expect(loopback.querySelector('button.more')).not.toBeNull();
  });

  it('shows the domain at the port a website may lead to before the one of this server', async () => {
    const port = { serverPort: 8080, containerPort: '8080/tcp', reach: null };
    const page: ContainerPage = {
      ...SHOP,
      ports: [
        { ...port, address: '127.0.0.1', forWebsites: false },
        { ...port, address: '10.20.0.5', forWebsites: true },
      ],
    };
    const { element } = await render(page, true, [], { list: pageEnvelope([PUBLISHED_ROW]) });
    const [local, far] = [
      ...element.querySelectorAll<HTMLElement>('.address tr[data-port="8080/tcp"]'),
    ];
    expect(local.querySelector('a.domain')).toBeNull();
    expect(far.textContent).toContain('10.20.0.5:8080');
    expect(far.querySelector('a.domain')).not.toBeNull();
  });

  it('says what is wrong with a certificate and lets the note of the site replace it', async () => {
    const prefix = 'containers.container.view.address';
    const cases: CertificateCase[] = [
      { change: PENDING_ROW, text: `${prefix}.certificatePending`, warned: false },
      { change: { certificate: 'none' }, text: `${prefix}.certificateNone`, warned: false },
      { change: { certificate: 'failed' }, text: `${prefix}.certificateFailed`, warned: true },
      { change: { note: 'The site is not served' }, text: 'The site is not served', warned: true },
    ];
    for (const { change, text, warned } of cases) {
      TestBed.resetTestingModule();
      const { element } = await renderShop(pageEnvelope([{ ...PUBLISHED_ROW, ...change }]));
      const detail = portRow(element, '8080/tcp').querySelector('.detail');
      expect(detail?.textContent?.trim()).toBe(text);
      expect(detail?.classList.contains('warned')).toBe(warned);
    }
  });

  it('shows a domain that cannot be opened as text without buttons', async () => {
    const { element, find } = await renderShop(pageEnvelope(HOSTING_OFF_ROWS));
    expect(find('.address span.domain')?.textContent).toContain('api.example.com');
    expect(element.querySelector('.address a, .address button[data-action]')).toBeNull();
    expect(find('.address button.more')).toBeNull();
  });

  it('adds a last row for a publication whose port is gone', async () => {
    const { element } = await renderShop(pageEnvelope([WAITING_ROW, PUBLISHED_ROW]));
    const rows = [...element.querySelectorAll('.address tbody tr')];
    expect(rows).toHaveLength(3);
    const cells = [...rows[2].querySelectorAll('td')].map((cell) => cell.textContent?.trim());
    expect(cells.slice(0, 2)).toEqual(['—', '3000/tcp']);
    expect(cells[2]).toContain('admin.example.com');
    expect(cells[2]).toContain('Waits for port 3000/tcp');
  });

  it('keeps the ports when publications cannot be read and reads them again on demand', async () => {
    const failed = errorEnvelope({ code: 'unavailable', key: 'keel.error.unavailable' });
    const { element, find, fixture } = await renderShop([failed, pageEnvelope([PUBLISHED_ROW])]);
    expect(element.querySelectorAll('.address tbody tr')).toHaveLength(2);
    expect(find('.address .unread')?.textContent).toContain(
      'containers.container.view.address.unread',
    );

    find('.address .unread button')?.click();
    await settle(fixture);
    expect(find('.address a.domain')).not.toBeNull();
    expect(find('.address .unread')).toBeNull();
  });

  it('reads publications again with the page and after events of the site', async () => {
    const { client, events, fixture } = await renderShop(pageEnvelope([]), [{ ...SHOP }]);
    fixture.componentInstance.load();
    await settle(fixture);
    expect(client.callsOf(PUBLICATION_LIST)).toHaveLength(2);

    events.next({ type: 'hosting.certificate.issued' } as KeelEvent);
    await new Promise((done) => setTimeout(done, 300));
    await settle(fixture);
    expect(client.callsOf(PUBLICATION_LIST)).toHaveLength(3);
  });

  it('reads publications again when the person comes back to the page', async () => {
    const { client, fixture } = await renderShop(pageEnvelope([]));
    const router = TestBed.inject(Router);
    await router.navigateByUrl('/f/containers.publication.create');
    await router.navigateByUrl('/');
    await settle(fixture);
    expect(client.callsOf(PUBLICATION_LIST)).toHaveLength(2);
  });

  it('never shows the late answer of an earlier read', async () => {
    const { client, element, fixture } = await renderShop(pageEnvelope([]));
    const answers = [new Subject<Envelope>(), new Subject<Envelope>()];
    let asked = 0;
    const call = client.call.bind(client);
    jest
      .spyOn(client, 'call')
      .mockImplementation((func, params, options) =>
        func === PUBLICATION_LIST
          ? (answers[asked++].asObservable() as never)
          : call(func, params, options),
      );
    const card: ContainersAddressComponent = fixture.debugElement.query(
      By.directive(ContainersAddressComponent),
    ).componentInstance;
    card.load();
    await settle(fixture);
    card.load();
    await settle(fixture);

    answers[1].next(pageEnvelope([{ ...PUBLISHED_ROW, domain: 'new.example.com' }]));
    await settle(fixture);
    answers[0].next(pageEnvelope([{ ...PUBLISHED_ROW, domain: 'old.example.com' }]));
    await settle(fixture);
    expect(portRow(element, '8080/tcp').textContent).toContain('new.example.com');
  });

  it('opens the form of a publication with the container and the port', async () => {
    const { element, screen } = await renderShop(pageEnvelope([PUBLISHED_ROW, UNPUBLISHED_ROW]));
    portRow(element, '9090/tcp').querySelector<HTMLElement>('[data-action="publish"]')?.click();
    expect(screen).toHaveBeenCalledWith({
      screen: 'containers.publication.create',
      params: { container: SHOP.id, port: '9090/tcp' },
    });
  });

  it('unpublishes after the confirmation and reads publications again', async () => {
    const { client, confirm, element, fixture } = await renderShop(pageEnvelope([PUBLISHED_ROW]));
    portRow(element, '8080/tcp').querySelector<HTMLElement>('button.more')?.click();
    await settle(fixture);
    menuItem('unpublish')?.click();
    await settle(fixture);

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(client.callsOf(UNPUBLISH).map((entry) => entry.params)).toEqual([{ id: 'pub_1' }]);
    expect(client.callsOf(PUBLICATION_LIST)).toHaveLength(2);
  });

  it('holds the buttons of the card while an action runs', async () => {
    const { confirm, element, fixture } = await renderShop(
      pageEnvelope([PUBLISHED_ROW, UNPUBLISHED_ROW]),
    );
    confirm.mockReturnValue({ afterClosed: new Promise(() => undefined) } as never);
    portRow(element, '8080/tcp').querySelector<HTMLElement>('button.more')?.click();
    await settle(fixture);
    menuItem('unpublish')?.click();
    await settle(fixture);

    const buttons = [...element.querySelectorAll('.address .tools button')];
    expect(buttons).toHaveLength(2);
    expect(buttons.every((button) => button.hasAttribute('disabled'))).toBe(true);
  });

  it('offers to change, open and remove an ordinary port and keeps Publish a button', async () => {
    const { client, element, fixture } = await renderPorts(
      OWNED,
      [LOCAL_PORT_ROW],
      [UNPUBLISHED_ROW],
    );
    expect(client.callsOf(PORT_LIST).map((call) => call.params)).toEqual([
      { page: 1, pageSize: 200, scope: { container: OWNED.id } },
    ]);
    expect(portRow(element, '9090/tcp').querySelector('[data-action="publish"]')).not.toBeNull();
    expect(await menuOf(fixture, element, '9090/tcp')).toEqual([
      'port.edit',
      'port.open',
      'port.remove',
    ]);
  });

  it('puts the actions of the publication between those of a published port', async () => {
    const { element, fixture } = await renderPorts(OWNED, [PUBLISHED_PORT_ROW], [PUBLISHED_ROW]);
    expect(await menuOf(fixture, element, '8080/tcp')).toEqual([
      'port.edit',
      'publication.edit',
      'publication.unpublish',
    ]);
  });

  it('warns about a port open to the world and offers to close it', async () => {
    const { element, fixture } = await renderPorts(EXPOSED, [EXPOSED_PORT_ROW], [EXPOSED_ROW]);
    const row = portRow(element, '9090/tcp');
    expect(row.querySelector('.exposed')?.textContent).toContain(
      'containers.container.view.address.internet',
    );
    expect(row.querySelector('[data-action="publish"]')).toBeNull();
    expect(portRow(element, '8080/tcp').querySelector('.exposed')).toBeNull();
    expect(await menuOf(fixture, element, '9090/tcp')).toEqual([
      'port.edit',
      'port.close',
      'port.remove',
    ]);
  });

  it('closes and removes a port after a confirmation and reads the card again', async () => {
    const { client, confirm, element, fixture } = await renderPorts(EXPOSED, [EXPOSED_PORT_ROW]);
    await menuOf(fixture, element, '9090/tcp');
    menuItem('close')?.click();
    await settle(fixture);
    await menuOf(fixture, element, '9090/tcp');
    menuItem('remove')?.click();
    await settle(fixture);

    const params = [{ id: EXPOSED_PORT_ROW.id }];
    expect(client.callsOf(PORT_CLOSE).map((call) => call.params)).toEqual(params);
    expect(client.callsOf(PORT_REMOVE).map((call) => call.params)).toEqual(params);
    expect(confirm).toHaveBeenLastCalledWith(expect.objectContaining({ destructive: true }));
    expect(client.callsOf(PORT_LIST)).toHaveLength(3);
    expect(client.callsOf(PUBLICATION_LIST)).toHaveLength(3);
  });

  it('opens the forms of a port from its menu', async () => {
    const { element, fixture, screen } = await renderPorts(OWNED, [LOCAL_PORT_ROW]);
    await menuOf(fixture, element, '9090/tcp');
    menuItem('open')?.click();
    expect(screen).toHaveBeenCalledWith({
      screen: 'containers.container.port.open',
      params: { id: LOCAL_PORT_ROW.id },
    });
  });

  it('keeps the card of a container without ports to add one', async () => {
    const { element, find, screen } = await renderPorts(NO_PORTS, []);
    expect(find('.address .none')?.textContent).toContain('containers.container.view.address.none');
    expect(element.querySelector('.address table')).toBeNull();

    find('.address [data-action="add"]')?.click();
    expect(screen).toHaveBeenCalledWith({
      screen: PORT_ADD,
      params: { id: NO_PORTS.id },
    });
  });

  it('leaves the ports of a container of a stack alone', async () => {
    const { client, find } = await renderPorts(SHOP, [LOCAL_PORT_ROW], [UNPUBLISHED_ROW]);
    expect(client.callsOf(PORT_LIST)).toEqual([]);
    expect(find('.address [data-action="add"]')).toBeNull();
    expect(find('.address button.more')).toBeNull();
  });

  it('publishes while the ports cannot be read and reads them again on demand', async () => {
    const failed = errorEnvelope({ code: 'unavailable', key: 'keel.error.unavailable' });
    const { element, find, fixture, screen } = await render(OWNED, true, [], {
      list: pageEnvelope([UNPUBLISHED_ROW]),
      ports: [failed, pageEnvelope([LOCAL_PORT_ROW])],
    });
    expect(element.querySelectorAll('.address .unread')).toHaveLength(1);
    expect(find('.address .ports-unread')).not.toBeNull();
    expect(find('.address button.more')).toBeNull();
    portRow(element, '9090/tcp').querySelector<HTMLElement>('[data-action="publish"]')?.click();
    expect(screen).toHaveBeenCalledTimes(1);

    find('.address .ports-unread button')?.click();
    await settle(fixture);
    expect(find('.address .ports-unread')).toBeNull();
    expect(portRow(element, '9090/tcp').querySelector('button.more')).not.toBeNull();
  });

  it('shows an open and a secret file and changes them from their menu', async () => {
    const { client, confirm, element, find, fixture, screen } = await renderFiles(
      FILED,
      pageEnvelope([OPEN_FILE_ROW, SECRET_FILE_ROW]),
    );
    expect(client.callsOf(FILE_LIST).map((call) => call.params)).toEqual([
      { page: 1, pageSize: 200, scope: { container: FILED.id } },
    ]);
    const open = find('.files tr[data-file="app.conf"]');
    expect(open?.querySelector('.path')?.textContent).toBe(OPEN_FILE_ROW.target);
    expect(open?.querySelector('.size')?.textContent?.trim()).toBe('1.8 KiB');
    expect(find('.files tr[data-file="signing.key"] .size')?.textContent?.trim()).toBe(
      'containers.container.view.secrets.hidden',
    );
    expect(find('.files .in-stack')).toBeNull();

    find('.files [data-action="add"]')?.click();
    expect(screen).toHaveBeenLastCalledWith({ screen: FILE_ADD, params: { id: FILED.id } });
    expect(await fileMenuOf(fixture, element, 'signing.key')).toEqual(['edit', 'remove']);
    menuItem('edit')?.click();
    expect(screen).toHaveBeenLastCalledWith({
      screen: FILE_EDIT,
      params: { id: SECRET_FILE_ROW.id },
    });
    await settle(fixture);
    await fileMenuOf(fixture, element, 'app.conf');
    menuItem('remove')?.click();
    await settle(fixture);

    expect(confirm).toHaveBeenLastCalledWith(expect.objectContaining({ destructive: true }));
    expect(client.callsOf(FILE_REMOVE).map((call) => call.params)).toEqual([
      { id: OPEN_FILE_ROW.id },
    ]);
    expect(client.callsOf(FILE_LIST)).toHaveLength(2);
  });

  it('shows the files of a container of a stack without actions', async () => {
    const list = pageEnvelope([{ ...OPEN_FILE_ROW, canChange: false }]);
    const { find } = await renderFiles(HEALTHY, list);
    expect(find('.files .path')?.textContent).toBe(OPEN_FILE_ROW.target);
    expect(find('.files .in-stack')?.textContent).toContain(
      'containers.container.view.files.in_stack',
    );
    expect(find('.files button.more')).toBeNull();
    expect(find('.files [data-action="add"]')).toBeNull();
  });

  it('offers no menu and no button when the description gives no actions', async () => {
    const { find } = await renderFiles(FILED, pageEnvelope([OPEN_FILE_ROW]), true);
    expect(find('.files .path')).not.toBeNull();
    expect(find('.files button.more')).toBeNull();
    expect(find('.files [data-action="add"]')).toBeNull();
  });

  it('says that there are no files only where one can be added', async () => {
    const owned = await renderFiles(FILED, pageEnvelope([]));
    expect(owned.find('.files .none')?.textContent).toContain(
      'containers.container.view.files.none',
    );
    expect(owned.find('.files table')).toBeNull();
    TestBed.resetTestingModule();

    const other = await renderFiles(HEALTHY, pageEnvelope([]));
    expect(other.find('.files')).toBeNull();
  });

  it('reads the files once when an event makes the page read again', async () => {
    const list = pageEnvelope([OPEN_FILE_ROW]);
    const { client, events, fixture } = await render(
      FILED,
      true,
      [{ ...FILED }],
      null,
      REMOVE_UNPUBLISHED,
      { list },
    );
    events.next({ type: 'containers.container.updated' } as KeelEvent);
    await new Promise((done) => setTimeout(done, 300));
    await settle(fixture);
    expect(client.callsOf(CONTAINER_GET)).toHaveLength(2);
    expect(client.callsOf(FILE_LIST)).toHaveLength(2);
  });

  it('reads files that could not be read again on demand, with or without a right', async () => {
    const failed = errorEnvelope({ code: 'unavailable', key: 'keel.error.unavailable' });
    const owned = await renderFiles(FILED, [failed, pageEnvelope([OPEN_FILE_ROW])]);
    expect(owned.find('.files .none')).toBeNull();
    owned.find('.files .unread button')?.click();
    await settle(owned.fixture);
    expect(owned.find('.files .unread')).toBeNull();
    expect(owned.find('.files .path')).not.toBeNull();
    TestBed.resetTestingModule();

    const other = await renderFiles(HEALTHY, failed);
    expect(other.find('.files .unread button')).not.toBeNull();
    expect(other.find('.files [data-action="add"]')).toBeNull();
  });

  it('does not repeat a secret file among the secrets', async () => {
    const { find } = await render({
      ...HEALTHY,
      secrets: [
        { name: 'DB_PASSWORD', path: null },
        { name: 'signing.key', path: '/etc/shop/keys/signing.key' },
      ],
    });
    expect(find('.secrets')?.textContent).toContain('DB_PASSWORD');
    expect(find('.secrets')?.textContent).not.toContain('signing.key');
  });

  it.each([
    ['null', { ...HEALTHY, terminal: null }],
    ['absent', HEALTHY],
  ])('has no terminal tab when the terminal is %s', async (_, page) => {
    const { tabs } = await renderTerminal(page);
    expect(tabs()).toBe(2);
  });

  it('says why no terminal opens', async () => {
    const { find, openTab } = await renderTerminal(TERMINAL_REFUSED);
    await openTab(TERMINAL_TAB);

    expect(find('.refused')?.textContent?.trim()).toBe('containers.failed.not_running');
    expect(find('button.open-terminal')).toBeNull();
  });

  it('opens a terminal only by the button and keeps it across the tabs', async () => {
    const { client, dialled, fixture, find, openTab, openSession } = await renderTerminal();
    await openTab(TERMINAL_TAB);
    expect(client.callsOf(CONTAINER_TERMINAL)).toHaveLength(0);
    expect(fixture.componentInstance.unsaved()).toBe(false);

    await openSession();
    expect(client.callsOf(CONTAINER_TERMINAL).map((call) => call.params)).toEqual([
      { id: HEALTHY.id, shell: 'auto', columns: 80, rows: 24 },
    ]);
    const terminal = find('keel-terminal');
    await openTab(0);
    expect(fixture.componentInstance.unsaved()).toBe(true);
    await openTab(TERMINAL_TAB);

    expect(find('keel-terminal')).toBe(terminal);
    expect(dialled[0].closedWith).toEqual([]);
    fixture.destroy();
    expect(dialled[0].closedWith).toEqual([1000]);
  });

  it('asks before the header leaves a page with an open terminal', async () => {
    const { confirmDiscard, fixture, find, leave, openSession } = await renderTerminal();
    await openSession();

    find<HTMLButtonElement>('button.leading')?.click();
    await settle(fixture);
    expect(confirmDiscard).toHaveBeenCalledTimes(1);
    expect(leave).not.toHaveBeenCalled();

    confirmDiscard.mockResolvedValue(true);
    find<HTMLButtonElement>('button.leading')?.click();
    await settle(fixture);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['the right is gone', ok({ ...TERMINAL_OFFERED, terminal: null })],
    ['the container stopped', ok(TERMINAL_REFUSED)],
    ['the container is gone', errorEnvelope({ code: 'not_found', key: 'keel.error.not_found' })],
  ])('keeps an open terminal when %s', async (_, answer) => {
    const { dialled, find, tabs, openSession, reread } = await renderTerminal();
    await openSession();
    const terminal = find('keel-terminal');

    await reread(answer);

    expect(tabs()).toBe(3);
    expect(find('keel-terminal')).toBe(terminal);
    expect(dialled[0].closedWith).toEqual([]);
  });

  it('offers no actions for a container that is gone and keeps what its terminal said', async () => {
    const { find, offered, fixture, openSession, reread } = await renderTerminal();
    await openSession();
    find<HTMLButtonElement>('keel-terminal [data-action="close"]')?.click();
    await settle(fixture);
    const terminal = find('keel-terminal');

    await reread(errorEnvelope({ code: 'not_found', key: 'keel.error.not_found' }));

    expect(offered()).toEqual([]);
    expect(find('.removed')?.textContent).toContain('containers.failed.no_container');
    expect(find('keel-terminal')).toBe(terminal);
  });
});
