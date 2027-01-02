import { signal } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router, provideRouter } from '@angular/router';
import {
  KEEL_READY_PROBE,
  KEEL_WEB_SOCKET,
  KeelClient,
  KeelEvents,
  KeelRestart,
} from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import {
  KEEL_VIEW_CONTEXT,
  KEEL_WORKSPACE,
  KeelAside,
  KeelNavigation,
  KeelTasks,
} from '@globalart/keel/renderer';
import { KEEL_TERMINAL_ENGINE } from '@globalart/keel/terminal';
import { KeelMockClient, errorEnvelope } from '@globalart/keel/testing';
import {
  PhxConfirmService,
  PhxToastService,
  providePhoenixIcons,
  type PhxConfirmRef,
} from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import {
  KIND_LISTS,
  OBJECT_DELETE,
  OBJECT_DELETE_PREVIEW,
  OBJECT_GET,
  OBJECT_YAML,
  OBJECT_YAML_APPLY,
  OBJECT_YAML_CHECK,
  POD_LOG,
  POD_TERMINAL,
  TERMINAL_OFF_REASON,
  listOf,
  type ObjectPage,
  type Opening,
} from './object/object';
import { KubeObjectComponent } from './object/object.component';
import { KubePodTerminalComponent } from './object/terminal.component';
import {
  ABSENT,
  BARE_NODE,
  CHECKED_OBJECT,
  CLOSED_YAML,
  CONFIG_MAP,
  EMPTY,
  FOREIGN,
  INGRESS,
  LEFT_OUT,
  MANAGED_CONFIG_MAP,
  MANAGED_PREVIEW,
  NODE,
  NODE_EVENTS_LEFT_OUT,
  NOTHING_READ,
  OBJECT_FUNCTIONS,
  OPENED_OBJECT,
  OUTDATED,
  OUTSIDE,
  PARTIAL,
  POD,
  POD_OF_ONE_CONTAINER,
  POD_WITHOUT_STATUS,
  PREVIEW,
  SECRETS_OFF,
  SERVICE,
  SILENT,
  TERMINAL_OFF,
  UNTOLD,
} from './object/object.fixtures';
import { FakeAside } from './shared/beside.fixtures';
import { RECONNECT_MIN_MS } from './workload/follow-log';
import { KubeYamlStore } from './workload/yaml.store';

const LOGS_TAB = 3;
const POD_OF_ONE_CONTAINER_WITHOUT_TERMINAL: ObjectPage = {
  ...POD_OF_ONE_CONTAINER,
  actions: { ...POD_OF_ONE_CONTAINER.actions, terminal: undefined },
};
const TERMINAL_TAB = 4;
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

  drop(code: number, reason = ''): void {
    this.dispatchEvent(new CloseEvent('close', { code, reason }));
  }
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  page: ObjectPage,
  answers: Record<string, Envelope | Envelope[]> = {},
  url = '/',
  home: { canLeave: boolean; confirmDiscard?: () => Promise<boolean> } | null = null,
  cluster = page.cluster.id,
  aside: FakeAside | null = null,
  descriptors = OBJECT_FUNCTIONS,
) {
  const client = new KeelMockClient({
    answers: { [OBJECT_GET]: ok(page), [OBJECT_YAML]: ok(OPENED_OBJECT), ...answers },
    descriptors,
  });
  const screens = jest.fn();
  const leave = jest.fn();
  const replace = jest.fn();
  const agree = jest.fn();
  const retitle = jest.fn();
  const dialled: FakeSocket[] = [];
  TestBed.configureTestingModule({
    imports: [KubeObjectComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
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
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: new Subject<KeelEvent>() } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: {} },
      {
        provide: KeelNavigation,
        useValue: {
          leave,
          replace,
          screen: screens,
          url: ({ screen, params }: Opening) => `/?to=${screen}&cluster=${params['cluster']}`,
        },
      },
      ...(home === null
        ? []
        : [
            {
              provide: KEEL_WORKSPACE,
              useValue: {
                retitle,
                refreshes: new Subject<void>(),
                canLeave: () => home.canLeave,
                confirmDiscard: home.confirmDiscard,
                agree,
              },
            },
          ]),
      ...(aside === null ? [] : [{ provide: KeelAside, useValue: aside }]),
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: { id: page.object, cluster } },
      },
    ],
  });
  jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(true);
  await TestBed.inject(Router).navigateByUrl(url);
  const fixture = TestBed.createComponent(KubeObjectComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const screen = fixture.componentInstance;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const text = (selector: string) =>
    find(selector)?.textContent?.replace(/\s+/g, ' ').trim() ?? null;
  const sections = () =>
    [...element.querySelectorAll('[data-section]')].map((card) =>
      card.getAttribute('data-section'),
    );
  const openTab = async (index: number) => {
    await screen.selectTab(index);
    await settle(fixture);
  };
  return {
    client,
    dialled,
    screens,
    leave,
    replace,
    retitle,
    agree,
    fixture,
    element,
    screen,
    find,
    text,
    sections,
    openTab,
  };
}

describe('the page of an object', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('shows a pod with its containers and opens its owner', async () => {
    const { client, find, text, sections, screens, element } = await render(POD);

    expect(client.callsOf(OBJECT_GET)[0].params).toEqual({
      id: POD.object,
      cluster: POD.cluster.id,
    });
    expect(text('.place')).toBe('production · shop · Pod');
    expect(text('.ready')).toBe('kube.pod.status.crashing');
    expect(find('.managed')).not.toBeNull();
    expect(sections()).toEqual(['containers', 'conditions', 'events', 'facts', 'labels']);
    expect(find('button.leading')).not.toBeNull();
    expect(text('[data-row="checkout"]')).toContain('kube.object.view.container.startsAgain');
    expect(element.querySelectorAll('[role="tab"]')).toHaveLength(5);
    expect(find('button.edit-yaml')).toBeNull();
    expect(find('.no-actions')).toBeNull();

    find<HTMLButtonElement>('[data-row="owner"] button')?.click();
    expect(screens).toHaveBeenCalledWith({ screen: 'kube.workload.get', params: { id: 'wl_1' } });
  });

  it('keeps one header in front of the tabs of a full page', async () => {
    const { element, find, openTab } = await render(POD);
    const header = find('phx-page-header');
    await openTab(2);

    expect(element.querySelectorAll('phx-page-header')).toHaveLength(1);
    expect(find('phx-page-header')).toBe(header);
    expect(header?.nextElementSibling).toBe(find('phx-tab-group'));
    expect(header?.classList).toContain('tabbed');
  });

  it('shows the ports and the pods of a service and offers no log', async () => {
    const { find, sections, screens, element } = await render(SERVICE);

    expect(sections()).toEqual(['ports', 'pods', 'events', 'facts', 'labels']);
    expect(element.querySelectorAll('[data-section="pods"] button.link')).toHaveLength(1);
    expect(element.querySelectorAll('[role="tab"]')).toHaveLength(3);
    find<HTMLButtonElement>('[data-section="pods"] button.link')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: OBJECT_GET,
      params: { id: SERVICE.pods[0].object, cluster: SERVICE.cluster.id },
    });
  });

  it('names the namespace of every pod on a node instead of the node and opens one', async () => {
    const { element, find, text, screens } = await render(NODE);
    const headings = [...element.querySelectorAll('[data-section="pods"] th')];

    expect(headings.map((heading) => heading.textContent?.trim())).toEqual([
      'kube.workload.view.pods.pod',
      'kube.pod.column.namespace',
      'kube.workload.view.pods.state',
    ]);
    expect(text('[data-row="kube-system/coredns-7f8d9c-x2lqv"]')).toContain('kube-system');
    find<HTMLButtonElement>('[data-row="shop/checkout-6d9f7c-p7d5s"] button.link')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: OBJECT_GET,
      params: { id: NODE.pods[0].object, cluster: NODE.cluster.id },
    });
  });

  it('leads from every kind of the table to its list', () => {
    for (const [kind, list] of KIND_LISTS) {
      expect(list).toMatch(/^kube\.[a-z_]+\.list$/);
      expect(listOf(`cluster/${kind}/shop/name`)).toBe(list);
    }
    expect(listOf('cluster/node//eu-3')).toBe('kube.node.list');
    expect(listOf('cluster/bucket/shop/static')).toBe('kube.flux_source.list');
    expect(listOf('cluster/backups.example.com/shop/nightly')).toBeNull();
  });

  it('shows the keys of a config map with their sizes and no values', async () => {
    const { text, sections } = await render(CONFIG_MAP);

    expect(sections()).toEqual(['keys', 'facts']);
    expect(text('[data-row="app.yaml"]')).toBe('app.yaml 2 KiB');
    expect(text('[data-row="logo.png"]')).toBe('logo.png kube.object.view.binary 512 B');
  });

  it('shows the rules and the certificates of an ingress', async () => {
    const { text, sections, element } = await render(INGRESS);

    expect(sections()).toEqual(['rules', 'tls', 'facts']);
    expect(element.querySelectorAll('[data-section="rules"] tbody tr')).toHaveLength(2);
    expect(text('[data-section="tls"] tbody tr')).toBe('shop.example.com shop-tls');
  });

  it('says that there is nothing more to show of a bare object', async () => {
    const { text, sections, find } = await render(EMPTY);

    expect(sections()).toEqual([]);
    expect(text('.empty')).toBe('kube.object.view.empty');
    expect(find('.age')).toBeNull();
  });

  it('tells a missing right from a failed read in the part itself', async () => {
    const { text, openTab } = await render(PARTIAL);

    expect(text('[data-section="pods"] .why')).toBe('kube.overview.part.denied');
    expect(text('[data-row="owner"] .why')).toBe('kube.overview.part.unread');

    await openTab(2);
    expect(text('.why')).toBe('kube.overview.part.denied');
  });

  it.each([
    [OUTDATED, 'button.update-rights'],
    [FOREIGN, 'button.open-rights'],
    [OUTSIDE, 'button.edit-cluster'],
    [LEFT_OUT, 'button.edit-cluster'],
    [NOTHING_READ, 'button.edit-cluster'],
    [SECRETS_OFF, 'button.edit-cluster'],
    [ABSENT, null],
    [SILENT, 'button.retry'],
  ])('replaces the page with the refusal and its action: %#', async (page, action) => {
    const { find } = await render(page);

    expect(find('.refusal')?.textContent).toContain(page.refusal?.title);
    expect(find('.refusal')?.textContent).toContain(page.refusal?.text);
    expect(find('[role="tab"]')).toBeNull();
    for (const other of [
      'button.update-rights',
      'button.open-rights',
      'button.edit-cluster',
      'button.retry',
    ]) {
      expect(find(other) !== null).toBe(other === action);
    }
  });

  it('leads from a refusal to the rights and to the cluster', async () => {
    const outdated = await render(OUTDATED);
    outdated.find<HTMLButtonElement>('button.update-rights')?.click();
    expect(outdated.screens).toHaveBeenCalledWith({
      screen: 'kube.cluster.rights',
      params: { cluster: OUTDATED.cluster.id },
    });
    TestBed.resetTestingModule();

    const outside = await render(OUTSIDE);
    outside.find<HTMLButtonElement>('button.edit-cluster')?.click();
    expect(outside.screens).toHaveBeenCalledWith({
      screen: 'kube.cluster.edit',
      params: { id: OUTSIDE.cluster.id },
    });
  });

  it.each([
    [NODE_EVENTS_LEFT_OUT, 'kube.object.view.leftOut.nodeEvents'],
    [{ ...NODE_EVENTS_LEFT_OUT, kind: 'PersistentVolume' }, 'kube.object.view.leftOut.events'],
  ])('says that the events are kept where Keel does not read: %#', async (page, words) => {
    const { find, text, openTab, screens } = await render(page);

    await openTab(2);

    expect(text('.left-out')).toBe(words);
    expect(find('keel-kube-unavailable')).toBeNull();
    expect(find('keel-kube-events-panel')?.textContent).not.toContain(
      'kube.workload.view.events.none',
    );
    find<HTMLButtonElement>('button.edit-cluster')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: 'kube.cluster.edit',
      params: { id: page.cluster.id },
    });
  });

  it('offers no way to the settings of the cluster to a person who may not change them', async () => {
    const descriptors = OBJECT_FUNCTIONS.filter((entry) => entry.name !== 'kube.cluster.edit');
    const viewed = (page: ObjectPage) =>
      render(page, {}, '/', null, page.cluster.id, null, descriptors);

    const refused = await viewed(LEFT_OUT);
    expect(refused.find('.refusal')?.textContent).toContain(LEFT_OUT.refusal?.title);
    expect(refused.find('button.edit-cluster')).toBeNull();
    TestBed.resetTestingModule();

    const node = await viewed(NODE_EVENTS_LEFT_OUT);
    await node.openTab(2);
    expect(node.text('.left-out')).toBe('kube.object.view.leftOut.nodeEvents');
    expect(node.find('button.edit-cluster')).toBeNull();
  });

  it('keeps the tab in the address', async () => {
    const { openTab } = await render(POD);

    await openTab(2);
    expect(TestBed.inject(Router).url).toBe('/#events');
    await openTab(0);
    expect(TestBed.inject(Router).url).toBe('/');
  });

  it('opens the tab the address names', async () => {
    const { find } = await render(POD, {}, '/#events');

    expect(find('keel-kube-event-table')).not.toBeNull();
    expect(find('keel-kube-object-overview')).toBeNull();
  });

  it('tells the type of an event on the events tab', async () => {
    const { element } = await render(POD, {}, '/#events');

    const state = element.querySelector('keel-kube-event-table .state');
    expect(state?.textContent).toContain('kube.event.status.warning');
    expect(state?.getAttribute('data-tone')).toBe('warning');
  });

  it('says why a tab is closed and asks the cluster for nothing', async () => {
    const { client, text, openTab } = await render(CLOSED_YAML);

    await openTab(1);
    expect(text('.closed')).toBe('kube.object.action.right');
    await openTab(LOGS_TAB);
    expect(text('.closed')).toBe('kube.object.action.right');
    expect(client.callsOf(OBJECT_YAML)).toHaveLength(0);
    expect(client.streams).toHaveLength(0);
  });

  it('shows the YAML for reading only where it may not be changed', async () => {
    const { client, find, openTab } = await render(POD);

    await openTab(1);

    expect(client.callsOf(OBJECT_YAML)[0].params).toEqual({
      id: POD.object,
      cluster: POD.cluster.id,
    });
    expect(find('.read-only')).not.toBeNull();
    expect(find('button.check-change')).toBeNull();
    expect(find('button.copy-yaml')).not.toBeNull();
  });

  it('keeps the page and says so while the cluster does not answer', async () => {
    const { find, screen, fixture, sections } = await render(CONFIG_MAP, {
      [OBJECT_GET]: [ok(CONFIG_MAP), ok(SILENT), ok(ABSENT)],
    });

    screen.load();
    await settle(fixture);

    expect(find('.silent')?.textContent).toContain('kube.object.view.silent');
    expect(find('.refusal')).toBeNull();
    expect(sections()).toEqual(['keys', 'facts']);

    screen.load();
    await settle(fixture);

    expect(find('.refusal')?.textContent).toContain(ABSENT.refusal?.title);
  });

  it('reads the text again with the page while nothing was typed', async () => {
    const { client, openTab, screen, fixture } = await render(CONFIG_MAP);
    await openTab(1);
    const store = fixture.debugElement.injector.get(KubeYamlStore);

    screen.load();
    await settle(fixture);
    expect(client.callsOf(OBJECT_YAML)).toHaveLength(2);
    expect(screen.unsaved()).toBe(false);

    store.editor.setValue('# edited\n');
    screen.load();
    await settle(fixture);

    expect(client.callsOf(OBJECT_YAML)).toHaveLength(2);
    expect(store.editor.value).toBe('# edited\n');
    expect(screen.unsaved()).toBe(true);
  });

  it('says in the header and in the facts what of the state was not told', async () => {
    const { text, find } = await render(UNTOLD);

    expect(text('.ready')).toBe('kube.workload.view.pods.state: kube.overview.part.deniedShort');
    expect(text('.managed-missing')).toBe(
      'kube.workload.column.manager: kube.overview.part.unread',
    );
    expect(find('[data-row="status"] .why')?.getAttribute('data-why')).toBe('denied');
    expect(find('[data-row="managed"] .why')?.getAttribute('data-why')).toBe('unread');
  });

  it('opens the list of the kind when another cluster was chosen', async () => {
    const { client } = await render(CONFIG_MAP, {}, '/', null, 'other');

    expect(TestBed.inject(Router).url).toBe('/?to=kube.config_map.list&cluster=other');
    expect(client.callsOf(OBJECT_GET)).toHaveLength(0);
  });

  it('checks a change of the object and keeps it when the page is refused', async () => {
    const { client, find, openTab, fixture, screen } = await render(CONFIG_MAP, {
      [OBJECT_GET]: [ok(CONFIG_MAP), ok(ABSENT)],
      [OBJECT_YAML_CHECK]: ok({ unchanged: true, changes: [] }),
    });
    await openTab(1);
    const store = fixture.debugElement.injector.get(KubeYamlStore);
    store.editor.setValue('# edited\n');
    await settle(fixture);

    await store.check();
    expect(client.callsOf(OBJECT_YAML_CHECK)[0].params).toEqual({
      id: CONFIG_MAP.object,
      version: '41',
      text: '# edited\n',
    });

    screen.load();
    await settle(fixture);

    expect(find('.refusal')).toBeNull();
    expect(find('.lost-object')?.textContent).toContain(ABSENT.refusal?.title);
    expect(find('keel-kube-yaml')).not.toBeNull();
  });

  it('follows the log of a pod and asks from the last line after a break', async () => {
    const { client, openTab, fixture } = await render(POD);
    await openTab(LOGS_TAB);
    const asked = { id: POD.object, container: 'checkout', previous: false };
    expect(client.streams).toEqual([{ func: POD_LOG, params: asked }]);
    jest.useFakeTimers();

    client.feed(POD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(POD_LOG).error(new Error('closed'));
    fixture.detectChanges();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);

    expect(client.streams[1].params).toEqual({ ...asked, since: '2026-12-25T17:00:00.000Z' });
  });

  it('puts a dash where a pod has no status', async () => {
    const { text } = await render(POD_WITHOUT_STATUS);

    expect(text('.ready')).toBe('—');
  });

  function answer(confirmed: boolean, checked = false): void {
    const ref = { afterClosed: Promise.resolve({ confirmed, checked }) };
    jest
      .spyOn(TestBed.inject(PhxConfirmService), 'open')
      .mockReturnValue(ref as unknown as PhxConfirmRef);
  }

  function ended(outcome: string, reason: string | null = null): Envelope {
    return ok({ deleted: 0, results: [{ id: CONFIG_MAP.id, outcome, reason }], notices: [] });
  }

  async function remove(
    page: ObjectPage,
    outcome: Envelope,
    agreed = false,
    home: { canLeave: boolean } | null = null,
    aside: FakeAside | null = null,
  ) {
    const preview = page.managed === null ? PREVIEW : MANAGED_PREVIEW;
    const answers = { [OBJECT_DELETE_PREVIEW]: ok(preview), [OBJECT_DELETE]: outcome };
    const rendered = await render(page, answers, '/', home, page.cluster.id, aside);
    answer(true, agreed);
    await rendered.screen.remove();
    await settle(rendered.fixture);
    return rendered;
  }

  it.each(['deleted', 'gone'])('goes back to the list once the object is %s', async (outcome) => {
    const { client, leave } = await remove(CONFIG_MAP, ended(outcome));

    const ids = { ids: [CONFIG_MAP.id] };
    expect(client.callsOf(OBJECT_DELETE_PREVIEW)[0].params).toEqual(ids);
    expect(client.callsOf(OBJECT_DELETE)[0].params).toEqual(ids);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('opens the list of the kind when there is no page to go back to', async () => {
    const home = { canLeave: false };
    const { leave, screens } = await remove(CONFIG_MAP, ended('deleted'), false, home);

    expect(leave).not.toHaveBeenCalled();
    expect(screens).toHaveBeenCalledWith({
      screen: 'kube.config_map.list',
      params: { cluster: CONFIG_MAP.cluster.id },
    });
  });

  it.each(['replaced', 'managed', 'refused', 'unsent'])(
    'stays and says why when the object is %s',
    async (outcome) => {
      const { client, leave, text } = await remove(CONFIG_MAP, ended(outcome, 'It was not done'));

      expect(leave).not.toHaveBeenCalled();
      expect(text('.kept')).toBe('It was not done');
      expect(client.callsOf(OBJECT_GET)).toHaveLength(2);
    },
  );

  it('leaves the reason of a refusal to the page alone', async () => {
    const warned = jest.spyOn(PhxToastService.prototype, 'warning');
    const refused = ok({
      deleted: 0,
      results: [{ id: CONFIG_MAP.id, outcome: 'refused', reason: 'It was not done' }],
      notices: ['ConfigMap shop/checkout-settings: It was not done'],
    });

    const { text } = await remove(CONFIG_MAP, refused);

    expect(text('.kept')).toBe('It was not done');
    expect(warned).not.toHaveBeenCalled();
  });

  it('says that a deletion with a lost answer may have happened', async () => {
    const { text } = await remove(CONFIG_MAP, ended('lost', 'The cluster did not answer'));

    expect(text('.kept')).toBe('kube.workload.error.lost');
  });

  it.each([
    ['keel.error.unavailable', 'kube.workload.error.lost'],
    ['keel.error.forbidden', null],
  ])('reads a failed call of a deletion: %s', async (key, said) => {
    const { screen, fixture, text } = await render(CONFIG_MAP, {
      [OBJECT_DELETE_PREVIEW]: ok(PREVIEW),
      [OBJECT_DELETE]: errorEnvelope({ code: 'unavailable', key, params: {} }),
    });
    Object.defineProperty(TestBed.inject(PhxConfirmService), 'confirms', { value: signal([{}]) });
    answer(true);

    const done = screen.remove();
    fixture.detectChanges();
    await done;
    await settle(fixture);

    expect(text('.kept')).toBe(said);
  });

  it('sends the agreement for an object managed by a delivery tool', async () => {
    const { client } = await remove(MANAGED_CONFIG_MAP, ended('deleted'), true);

    expect(client.callsOf(OBJECT_DELETE)[0].params).toEqual({
      ids: [CONFIG_MAP.id],
      managed: true,
    });
  });

  it('loads the delete button only while the agreed request runs', async () => {
    const answers = { [OBJECT_DELETE_PREVIEW]: ok(PREVIEW) };
    const { client, screen, fixture, find } = await render(CONFIG_MAP, answers);
    const confirms = TestBed.inject(PhxConfirmService);
    const dialogs = signal<unknown[]>([]);
    Object.defineProperty(confirms, 'confirms', { value: dialogs });
    let agree = (): void => undefined;
    const open = jest.spyOn(confirms, 'open').mockImplementation(() => {
      dialogs.set([{}]);
      const afterClosed = new Promise((resolve) => {
        agree = () => {
          dialogs.set([]);
          resolve({ confirmed: true });
        };
      });
      return { afterClosed } as unknown as PhxConfirmRef;
    });
    const sent = new Subject<Envelope>();
    const call = client.call.bind(client);
    jest
      .spyOn(client, 'call')
      .mockImplementation((func, params, options) =>
        func === OBJECT_DELETE ? sent : call(func, params, options),
      );
    const button = () => find<HTMLButtonElement>('button.delete');

    const done = screen.remove();
    await settle(fixture);
    expect(button()?.getAttribute('aria-busy')).toBeNull();

    button()?.click();
    await settle(fixture);
    expect(open).toHaveBeenCalledTimes(1);

    agree();
    await settle(fixture);
    expect(button()?.getAttribute('aria-busy')).toBe('true');

    sent.next(ended('refused', 'It was not done'));
    sent.complete();
    await done;
    await settle(fixture);
    expect(button()?.getAttribute('aria-busy')).toBeNull();
  });

  it('deletes nothing when the question is refused', async () => {
    const answers = { [OBJECT_DELETE_PREVIEW]: ok(PREVIEW) };
    const { client, screen, fixture } = await render(CONFIG_MAP, answers);
    answer(false);

    await screen.remove();
    await settle(fixture);

    expect(client.callsOf(OBJECT_DELETE)).toHaveLength(0);
  });

  it('offers no deletion where it is closed', async () => {
    const { find } = await render(EMPTY);

    expect(find('button.delete')).toBeNull();
  });

  it.each([
    ['kube.object.error.yaml_changed', {}, 'button.open-fresh'],
    ['kube.object.error.managed', { manager: 'Argo CD' }, '.yaml-managed'],
  ])('answers the refusal of a change %s', async (key, params, shown) => {
    const { client, find, openTab, fixture } = await render(CONFIG_MAP, {
      [OBJECT_YAML_CHECK]: ok(CHECKED_OBJECT),
      [OBJECT_YAML_APPLY]: errorEnvelope({ code: 'conflict', key, params }),
    });
    await openTab(1);
    const store = fixture.debugElement.injector.get(KubeYamlStore);
    store.editor.setValue('# edited\n');
    await settle(fixture);
    await store.check();
    await settle(fixture);

    await store.apply(false);
    await settle(fixture);

    expect(client.callsOf(OBJECT_YAML_APPLY)[0].params).toEqual({
      id: CONFIG_MAP.object,
      version: '41',
      text: '# edited\n',
      managed: false,
    });
    expect(find(shown)).not.toBeNull();
  });

  it('puts the four latest events of a pod on its overview and leads to the rest', async () => {
    const events = [1, 2, 3, 4, 5].map((turn) => ({ ...POD.events[0], message: `event ${turn}` }));
    const { element, find, text, fixture } = await render({ ...POD, events, eventsTotal: 9 });
    const rows = () => element.querySelectorAll('tbody tr');

    expect(element.querySelectorAll('[data-section="events"] tbody tr')).toHaveLength(4);
    expect(text('[data-section="events"] tbody tr')).toContain('kube.event.status.warning');
    expect(text('.all-events')).toBe('kube.object.view.allEvents');
    find<HTMLButtonElement>('.all-events')?.click();
    await settle(fixture);

    expect(TestBed.inject(Router).url).toBe('/#events');
    expect(rows()).toHaveLength(5);
  });

  it('stands beside a list with no close button and leaves the tab of Keel its name', async () => {
    const url = `/?id=${encodeURIComponent(CONFIG_MAP.object)}&cluster=${CONFIG_MAP.cluster.id}`;
    const home = { canLeave: true };
    const aside = new FakeAside();
    const { find, text, retitle } = await render(CONFIG_MAP, {}, url, home, undefined, aside);

    expect(find('button.leading')).toBeNull();
    expect(text('h1')).toBe(CONFIG_MAP.name);
    expect(retitle).not.toHaveBeenCalled();
  });

  it('asks the panel for room when the YAML is edited', async () => {
    const aside = new FakeAside();
    const widen = jest.spyOn(aside, 'widen');
    const { find, fixture } = await render(CONFIG_MAP, {}, '/', null, undefined, aside);

    find<HTMLButtonElement>('button.edit-yaml')?.click();
    await settle(fixture);

    expect(widen).toHaveBeenCalledTimes(1);
    expect(TestBed.inject(Router).url).toBe('/#yaml');
  });

  it('replaces the step of the panel when another cluster was chosen', async () => {
    const aside = new FakeAside();
    const { replace } = await render(CONFIG_MAP, {}, '/', null, 'other', aside);

    expect(replace).toHaveBeenCalledWith({
      screen: 'kube.config_map.list',
      params: { cluster: 'other' },
    });
    expect(TestBed.inject(Router).url).toBe('/');
  });

  it('goes a step back in the panel once the object is deleted', async () => {
    const home = { canLeave: false };
    const aside = new FakeAside();
    const { leave, screens } = await remove(CONFIG_MAP, ended('deleted'), false, home, aside);

    expect(leave).toHaveBeenCalledTimes(1);
    expect(screens).not.toHaveBeenCalled();
  });

  it('closes the log together with the content of the panel', async () => {
    const aside = new FakeAside();
    const { client, fixture } = await render(POD, {}, '/#logs', null, undefined, aside);
    expect(client.feed(POD_LOG).observed).toBe(true);

    fixture.destroy();

    expect(client.feed(POD_LOG).observed).toBe(false);
  });

  it('reads as one sheet beside a list, with the name above the tabs and no cards', async () => {
    const aside = new FakeAside();
    const { find, text, element } = await render(CONFIG_MAP, {}, '/', null, undefined, aside);
    const header = find('phx-page-header');
    const tabs = find('phx-tab-group');

    expect(element.querySelectorAll('phx-page-header')).toHaveLength(1);
    expect(header?.compareDocumentPosition(tabs as Node)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(tabs?.classList).toContain('appearance_flush');
    expect(header?.classList).not.toContain('tabbed');
    expect(text('[data-section="keys"] h2')).toBe('kube.object.view.keys');
    expect(find('phx-content-toggle')).toBeNull();
    expect(text('button.delete')).toBe('');
  });

  it('shows the containers of a pod with the ready count, the states and the limits', async () => {
    const { element, find, text } = await render(POD);
    const headings = [...element.querySelectorAll('[data-section="containers"] th')];
    const state = find('[data-row="checkout"] .state');

    expect(headings.map((heading) => heading.textContent?.trim())).toEqual([
      'kube.workload.view.logs.container',
      'kube.workload.view.pods.state',
      'kube.workload.view.pods.restarts',
      'kube.object.view.container.memoryLimit',
    ]);
    expect(text('[data-section="containers"] .extra')).toBe('kube.object.view.readyOf');
    expect(state?.getAttribute('data-tone')).toBe('danger');
    expect(state?.getAttribute('tabindex')).toBe('0');
    expect(text('[data-row="checkout"] td:last-child')).toBe('512 MiB');
    expect(text('[data-row="proxy"] td:last-child')).toBe('kube.workload.view.spec.noLimit');
  });

  it.each([
    [POD, 0],
    [POD_OF_ONE_CONTAINER, 3],
    [{ ...POD, containers: POD.containers.slice(0, 2) }, 3],
  ])('puts the facts of a container under it only when it is alone: %#', async (page, details) => {
    const { element, text } = await render(page);

    expect(element.querySelectorAll('[data-section="containers"] dd')).toHaveLength(details);
    expect(text('[data-section="containers"]')).toContain('kube.object.view.container.asks');
    expect(text('[data-section="containers"]')).toContain('registry.example.com/shop/checkout');
  });

  it('names the restarts under the name', async () => {
    const { text } = await render(POD);

    expect(text('.restarts')).toBe('kube.object.view.restarts.many');
  });

  it.each(['.ready', '[data-row="checkout"] .state'])(
    'tells the word of Kubernetes to who reaches %s with the keyboard',
    async (selector) => {
      const { find, fixture } = await render(POD);
      const held = find(selector);
      expect(held?.getAttribute('tabindex')).toBe('0');

      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab' }));
      held?.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
      await new Promise((done) => setTimeout(done, 200));
      await settle(fixture);

      expect(held?.getAttribute('aria-describedby')).toMatch(/^phx-tooltip-/);
    },
  );

  it('says nothing of restarts where there were none', async () => {
    const { find } = await render({ ...POD, restarts: 0 });

    expect(find('.restarts')).toBeNull();
  });

  it('tells the age of the pods of a service and the count of the ready ones', async () => {
    const { text } = await render(SERVICE);

    expect(text('[data-section="pods"] .extra')).toBe('kube.object.view.readyOf');
    expect(text('[data-row="checkout-6d9f7c-p7d5s"] td:last-child')).toContain(
      'kube.autoscaling.view.waited.',
    );
    expect(text('[data-row="checkout-6d9f7c-4kqzt"] td:last-child')).toBe('—');
  });

  it('reads as the design does beside a list', async () => {
    const events = [1, 2, 3, 4, 5].map((turn) => ({ ...POD.events[0], message: `event ${turn}` }));
    const page = { ...POD, events, eventsTotal: 9 };
    const aside = new FakeAside();
    const { find, text, fixture } = await render(page, {}, '/', null, undefined, aside);

    expect(find('[data-section="facts"] h2')).toBeNull();
    expect(text('[data-section="containers"] .header .note')).toBe('kube.object.view.readyOf');
    expect(text('[data-section="labels"] li')).toBe('app=checkout');
    expect(text('[data-section="events"] .more')).toBe('kube.object.view.allEvents');
    expect(find('[data-section="events"] .more')?.getAttribute('aria-label')).toBe(
      'kube.object.view.allEventsLabel',
    );
    expect(find('.all-events')).toBeNull();
    find<HTMLButtonElement>('[data-section="events"] .more')?.click();
    await settle(fixture);
    expect(TestBed.inject(Router).url).toContain('#events');
  });

  it.each([
    [SERVICE, true],
    [BARE_NODE, false],
  ])('hides the count of ready pods only beside their section: %#', async (page, hidden) => {
    const aside = new FakeAside();
    const { find } = await render(page, {}, '/', null, undefined, aside);

    expect(find('[data-row="kube.object.fact.pods_ready"]') === null).toBe(hidden);
  });

  it('says in one phrase that a service with a selector has no pods', async () => {
    const page = { ...SERVICE, pods: [], readiness: { ready: 0, total: 0 } };
    const { find, text } = await render(page);

    expect(text('[data-section="pods"] .none')).toBe('kube.object.view.noReadyPods');
    expect(find('[data-section="pods"] table')).toBeNull();
    expect(find('[data-section="pods"] .extra')?.textContent?.trim()).toBe('');
  });

  it.each([
    [false, ['name', 'port', 'podPort', 'protocol']],
    [true, ['name', 'port', 'podPort', 'protocol', 'nodePort']],
  ])('adds the port on the node only where there is one: %s', async (onNode, columns) => {
    const ports = SERVICE.ports.map((port) => ({ ...port, node: onNode ? port.node : null }));
    const { element } = await render({ ...SERVICE, ports });
    const headings = [...element.querySelectorAll('[data-section="ports"] th')];

    expect(headings.map((heading) => heading.textContent?.trim())).toEqual(
      columns.map((column) => `kube.object.view.column.${column}`),
    );
  });

  it.each([
    [60, 'kube.overview.nodes.shown'],
    [1, null],
  ])('says under the events how many of %s are shown', async (eventsTotal, said) => {
    const { text, openTab } = await render({ ...POD, eventsTotal });

    await openTab(2);

    expect(text('keel-kube-events-panel .shown')).toBe(said);
  });

  it.each([
    [POD, ['facts', 'containers', 'events', 'conditions', 'labels']],
    [SERVICE, ['facts', 'ports', 'pods', 'events', 'labels']],
  ])('puts the facts first and the labels last beside a list: %#', async (page, order) => {
    const aside = new FakeAside();
    const { sections } = await render(page, {}, '/', null, undefined, aside);

    expect(sections()).toEqual(order);
  });

  it('agrees to leave a tab while a change is on its way', async () => {
    const { client, fixture, openTab, agree } = await render(
      CONFIG_MAP,
      { [OBJECT_YAML_CHECK]: ok(CHECKED_OBJECT) },
      '/',
      { canLeave: true },
    );
    await openTab(1);
    const store = fixture.debugElement.injector.get(KubeYamlStore);
    store.editor.setValue('# edited\n');
    await settle(fixture);
    await store.check();
    await settle(fixture);
    const call = client.call.bind(client);
    jest
      .spyOn(client, 'call')
      .mockImplementation((func, params, options) =>
        func === OBJECT_YAML_APPLY ? new Subject<Envelope>() : call(func, params, options),
      );
    void store.apply(false);
    await settle(fixture);
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigate');
    expect(agree).not.toHaveBeenCalled();

    await openTab(0);

    expect(agree).toHaveBeenCalledTimes(1);
    expect(agree.mock.invocationCallOrder[0]).toBeLessThan(navigate.mock.invocationCallOrder[0]);
  });

  it.each([
    [CONFIG_MAP, 'ConfigMap · shop · production'],
    [NODE, 'Node · production'],
  ])('tells the head of the panel what stands in it: %#', async (page, kind) => {
    const aside = new FakeAside();
    const about = jest.spyOn(aside, 'about');

    await render(page, {}, '/', null, undefined, aside);

    expect(about).toHaveBeenLastCalledWith(page.name, kind);
  });

  it('offers no terminal where the server does not speak of one', async () => {
    const { element } = await render(POD_OF_ONE_CONTAINER_WITHOUT_TERMINAL);

    expect(element.querySelectorAll('[role="tab"]')).toHaveLength(4);
  });

  it('opens a terminal only by the button and keeps it across the tabs of the pod', async () => {
    const answers = { [POD_TERMINAL]: ok(TICKET) };
    const { client, dialled, fixture, find, screen, openTab } = await render(POD, answers);
    await openTab(TERMINAL_TAB);
    expect(client.callsOf(POD_TERMINAL)).toHaveLength(0);
    expect(screen.unsaved()).toBe(false);

    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);
    dialled[0].accept();
    await settle(fixture);

    expect(client.callsOf(POD_TERMINAL).map((call) => call.params)).toEqual([
      { id: POD.object, container: 'checkout', shell: 'auto', columns: 80, rows: 24 },
    ]);
    const terminal = find('keel-terminal');
    await openTab(0);
    expect(screen.unsaved()).toBe(true);
    await openTab(TERMINAL_TAB);
    expect(find('keel-terminal')).toBe(terminal);
    expect(dialled[0].closedWith).toEqual([]);

    fixture.destroy();
    expect(dialled[0].closedWith).toEqual([1000]);
  });

  it('shows a refusal of the terminal and gives the form back without asking again', async () => {
    const key = 'kube.pod.terminal.error.right';
    const refusal: Envelope = { ok: false, error: { code: 'unavailable', key } };
    const answers = { [POD_TERMINAL]: refusal };
    const { client, fixture, find, text, screen, openTab } = await render(POD, answers);
    await openTab(TERMINAL_TAB);

    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);

    expect(text('.failure')).toContain(key);
    expect(find('keel-terminal')).toBeNull();
    expect(find('button.open-terminal')).not.toBeNull();
    expect(screen.unsaved()).toBe(false);
    expect(client.callsOf(POD_TERMINAL)).toHaveLength(1);
  });

  it('opens an ended terminal again with the container chosen then', async () => {
    const answers = { [POD_TERMINAL]: ok(TICKET) };
    const { client, dialled, fixture, find, text, openTab } = await render(POD, answers);
    await openTab(TERMINAL_TAB);
    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);
    dialled[0].accept();
    dialled[0].drop(1000, 'done');
    await settle(fixture);

    const again = 'keel-terminal [data-action="retry"]';
    expect(text(again)).toBe('kube.object.view.terminal.open');
    const tab: KubePodTerminalComponent = fixture.debugElement.query(
      By.directive(KubePodTerminalComponent),
    ).componentInstance;
    tab.container.set('proxy');
    await settle(fixture);
    find<HTMLButtonElement>(again)?.click();
    await settle(fixture);

    expect(client.callsOf(POD_TERMINAL)[1].params).toMatchObject({ container: 'proxy' });
  });

  it.each([
    [4001, 'expired', 'kube.object.view.terminal.end.expired'],
    [1006, '', 'kube.object.view.terminal.end.lost'],
    [1000, 'done', null],
  ])('says why an open terminal ended with %i', async (code, reason, line) => {
    const answers = { [POD_TERMINAL]: ok(TICKET) };
    const { dialled, fixture, find, text, openTab } = await render(POD, answers);
    await openTab(TERMINAL_TAB);
    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);
    dialled[0].accept();

    dialled[0].drop(code, reason);
    await settle(fixture);

    expect(text('.ending')).toBe(line);
    expect(find('keel-terminal')).not.toBeNull();
  });

  it('asks before the header leaves a page with an open terminal', async () => {
    const confirmDiscard = jest.fn().mockResolvedValue(false);
    const home = { canLeave: true, confirmDiscard };
    const answers = { [POD_TERMINAL]: ok(TICKET) };
    const { dialled, fixture, find, leave, openTab } = await render(POD, answers, '/', home);
    await openTab(TERMINAL_TAB);
    find<HTMLButtonElement>('button.open-terminal')?.click();
    await settle(fixture);
    dialled[0].accept();
    await settle(fixture);

    find<HTMLButtonElement>('button.leading')?.click();
    await settle(fixture);
    expect(confirmDiscard).toHaveBeenCalledTimes(1);
    expect(leave).not.toHaveBeenCalled();

    confirmDiscard.mockResolvedValue(true);
    find<HTMLButtonElement>('button.leading')?.click();
    await settle(fixture);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('says why no terminal opens and leads to the settings of the cluster', async () => {
    const { find, text, screens, openTab } = await render(TERMINAL_OFF);
    await openTab(TERMINAL_TAB);

    expect(text('.refused')).toBe(TERMINAL_OFF_REASON);
    expect(find('button.open-terminal')).toBeNull();
    find<HTMLButtonElement>('keel-kube-pod-terminal button.edit-cluster')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: 'kube.cluster.edit',
      params: { id: TERMINAL_OFF.cluster.id },
    });
  });
});
