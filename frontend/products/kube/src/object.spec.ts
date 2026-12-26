import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import { KeelClient, KeelEvents } from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import {
  OBJECT_GET,
  OBJECT_YAML,
  OBJECT_YAML_CHECK,
  POD_LOG,
  type ObjectPage,
} from './object/object';
import { KubeObjectComponent } from './object/object.component';
import {
  ABSENT,
  CLOSED_YAML,
  CONFIG_MAP,
  EMPTY,
  FOREIGN,
  INGRESS,
  OBJECT_FUNCTIONS,
  OPENED_OBJECT,
  OUTDATED,
  OUTSIDE,
  PARTIAL,
  POD,
  SECRETS_OFF,
  SERVICE,
  SILENT,
} from './object/object.fixtures';
import { RECONNECT_MIN_MS } from './workload/follow-log';
import { KubeYamlStore } from './workload/yaml.store';

const LOGS_TAB = 3;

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
) {
  const client = new KeelMockClient({
    answers: { [OBJECT_GET]: ok(page), [OBJECT_YAML]: ok(OPENED_OBJECT), ...answers },
    descriptors: OBJECT_FUNCTIONS,
  });
  const screens = jest.fn();
  TestBed.configureTestingModule({
    imports: [KubeObjectComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: new Subject<KeelEvent>() } },
      { provide: KeelNavigation, useValue: { leave: jest.fn(), screen: screens } },
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: { id: page.object, cluster: page.cluster.id } },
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
  return { client, screens, fixture, element, screen, find, text, sections, openTab };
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
    expect(sections()).toEqual(['containers', 'conditions', 'facts', 'labels']);
    expect(text('[data-row="checkout"]')).toContain('CrashLoopBackOff');
    expect(element.querySelectorAll('[role="tab"]')).toHaveLength(4);
    expect(find('button.edit-yaml')).toBeNull();
    expect(find('.no-actions')).toBeNull();

    find<HTMLButtonElement>('[data-row="owner"] button')?.click();
    expect(screens).toHaveBeenCalledWith({ screen: 'kube.workload.get', params: { id: 'wl_1' } });
  });

  it('shows the ports and the pods of a service and offers no log', async () => {
    const { find, sections, screens, element } = await render(SERVICE);

    expect(sections()).toEqual(['ports', 'pods', 'facts']);
    expect(element.querySelectorAll('[data-section="pods"] button.link')).toHaveLength(1);
    expect(element.querySelectorAll('[role="tab"]')).toHaveLength(3);
    find<HTMLButtonElement>('[data-section="pods"] button.link')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: OBJECT_GET,
      params: { id: SERVICE.pods[0].object, cluster: SERVICE.cluster.id },
    });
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
    [FOREIGN, null],
    [OUTSIDE, 'button.edit-cluster'],
    [SECRETS_OFF, 'button.edit-cluster'],
    [ABSENT, null],
    [SILENT, 'button.retry'],
  ])('replaces the page with the refusal and its action: %#', async (page, action) => {
    const { find } = await render(page);

    expect(find('.refusal')?.textContent).toContain(page.refusal?.title);
    expect(find('.refusal')?.textContent).toContain(page.refusal?.text);
    expect(find('[role="tab"]')).toBeNull();
    for (const other of ['button.update-rights', 'button.edit-cluster', 'button.retry']) {
      expect(find(other) !== null).toBe(other === action);
    }
    expect(find('.apply-command') !== null).toBe(page.refusal?.command !== null);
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

  it('checks a change of the object and keeps it when the page is refused', async () => {
    const { client, find, openTab, fixture, screen } = await render(CONFIG_MAP, {
      [OBJECT_GET]: [ok(CONFIG_MAP), ok(SILENT)],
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
    expect(find('.lost-object')?.textContent).toContain(SILENT.refusal?.title);
    expect(find('keel-kube-yaml')).not.toBeNull();
  });

  it('follows the log of a pod and asks for a longer tail after a break', async () => {
    const { client, openTab, fixture } = await render(POD);
    await openTab(LOGS_TAB);
    const asked = { id: POD.object, container: 'checkout', previous: false };
    expect(client.streams).toEqual([{ func: POD_LOG, params: asked }]);
    jest.useFakeTimers();

    client.feed(POD_LOG).next({ at: '2026-12-25T17:00:00Z', level: 'info', text: 'one' });
    client.feed(POD_LOG).error(new Error('closed'));
    fixture.detectChanges();
    await jest.advanceTimersByTimeAsync(RECONNECT_MIN_MS);

    expect(client.streams[1].params).toEqual({ ...asked, tail: 5000 });
  });
});
