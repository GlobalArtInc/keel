import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import { KeelClient, KeelEvents, type CallOptions } from '@globalart/keel/client';
import type { CallError, Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KEEL_WORKSPACE, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject, throwError } from 'rxjs';
import { WORKLOAD_GET, type WorkloadPage } from './workload/workload';
import { KubeWorkloadComponent } from './workload/workload.component';
import {
  CHECKED,
  EDITED,
  HEALTHY,
  MANAGED,
  OPENED,
  RISKY_CHECKED,
} from './workload/workload.fixtures';
import { WORKLOAD_YAML, WORKLOAD_YAML_APPLY, WORKLOAD_YAML_CHECK, gitLines } from './workload/yaml';
import { KubeYamlStore } from './workload/yaml.store';

const YAML_TAB = 3;
const DONE = { id: 'wl_1', status: 'progress', ready: 2, wanted: 3, seen: true };

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

function failed(key: string, params: CallError['params'] = {}): Envelope {
  return { ok: false, error: { code: 'conflict', key, params } as CallError };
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
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(page: WorkloadPage, answers: Record<string, Envelope | Envelope[]> = {}) {
  const client = new HeldClient({
    answers: {
      [WORKLOAD_GET]: ok(page),
      [WORKLOAD_YAML]: ok(OPENED),
      [WORKLOAD_YAML_CHECK]: ok(CHECKED),
      [WORKLOAD_YAML_APPLY]: ok(DONE),
      ...answers,
    },
  });
  const events = new Subject<KeelEvent>();
  const leave = jest.fn();
  const agree = jest.fn();
  const workspace = { agree, retitle: jest.fn(), refreshes: new Subject<void>() };
  TestBed.configureTestingModule({
    imports: [KubeWorkloadComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelNavigation, useValue: { leave } },
      { provide: KEEL_WORKSPACE, useValue: workspace },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: page.id } } },
    ],
  });
  const confirm = jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(true);
  const fixture = TestBed.createComponent(KubeWorkloadComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const screen = fixture.componentInstance;
  const store = fixture.debugElement.injector.get(KubeYamlStore);
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const click = async (selector: string) => {
    find(selector)?.click();
    await settle(fixture);
  };
  const type = async (text: string) => {
    store.editor.setValue(text);
    await settle(fixture);
  };
  const openTab = async () => {
    await screen.selectTab(YAML_TAB);
    await settle(fixture);
  };
  const sent = (func: string) => client.callsOf(func).map((call) => call.params);
  return {
    client,
    events,
    confirm,
    leave,
    agree,
    fixture,
    screen,
    store,
    find,
    click,
    type,
    openTab,
    sent,
  };
}

async function checked(page: WorkloadPage, answers: Record<string, Envelope | Envelope[]> = {}) {
  const rendered = await render(page, answers);
  await rendered.openTab();
  await rendered.type(EDITED);
  await rendered.click('button.check-change');
  return rendered;
}

describe('the YAML of a workload', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
  });

  it('offers the tab only where the workload may be changed', async () => {
    const { find, screen } = await render({
      ...HEALTHY,
      actions: [],
      actionsReason: 'kube.workload.error.view_only',
    });

    expect(find('button.edit-yaml')).toBeNull();
    await screen.selectTab(YAML_TAB);
    expect(screen.tab()).toBe('versions');
  });

  it('checks only a changed text, copies it and discards it after a question', async () => {
    const { find, click, type, store, confirm, screen } = await render(HEALTHY);
    await click('button.edit-yaml');
    const copy = jest.spyOn(store, 'copy').mockImplementation();

    expect(screen.tab()).toBe('yaml');
    expect(find<HTMLButtonElement>('button.check-change')?.disabled).toBe(true);
    expect(find<HTMLButtonElement>('button.discard')?.disabled).toBe(true);

    await type(EDITED);
    await click('button.copy-yaml');
    expect(find<HTMLButtonElement>('button.check-change')?.disabled).toBe(false);
    expect(copy).toHaveBeenCalled();

    await click('button.discard');
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(store.text()).toBe(OPENED.text);
  });

  it('shows the difference, who else writes a field and what the server did not send', async () => {
    const { find, sent } = await checked(HEALTHY, {
      [WORKLOAD_YAML_CHECK]: ok({ ...CHECKED, changesTotal: 7 }),
    });

    expect(sent(WORKLOAD_YAML_CHECK)).toEqual([{ id: HEALTHY.id, version: '41', text: EDITED }]);
    expect(find('keel-diff')).not.toBeNull();
    expect(find('.changes .others')?.textContent).toContain('kube.workload.view.yaml.others');
    expect(find('.changes .more')?.textContent).toContain('kube.workload.view.yaml.shown');
    expect(find('.changes .pods')).not.toBeNull();
  });

  it('says that nothing changed and offers no apply', async () => {
    const { find } = await checked(HEALTHY, {
      [WORKLOAD_YAML_CHECK]: ok({ ...CHECKED, unchanged: true, changes: [], changesTotal: 0 }),
    });

    expect(find('.unchanged')).not.toBeNull();
    expect(find('button.apply-change')).toBeNull();
  });

  it('drops the result of a check on any edit and applies the checked text', async () => {
    const { find, click, type, sent } = await checked(HEALTHY);

    await type(`${EDITED}# more\n`);
    expect(find('button.apply-change')).toBeNull();

    await type(EDITED);
    await click('button.check-change');
    await click('button.apply-change');
    expect(sent(WORKLOAD_YAML_APPLY)).toEqual([
      { id: HEALTHY.id, version: '41', text: EDITED, managed: false },
    ]);
  });

  it('asks for consent to what a change gives power over, anew after every check', async () => {
    const { find, click, type, sent, fixture } = await checked(HEALTHY, {
      [WORKLOAD_YAML_CHECK]: ok(RISKY_CHECKED),
    });
    const tick = async () => {
      find<HTMLInputElement>('phx-checkbox.agree input')?.click();
      await settle(fixture);
    };
    const closed = () => find<HTMLButtonElement>('button.apply-change')?.disabled;

    expect(find('.risks')?.children).toHaveLength(2);
    expect(closed()).toBe(true);
    await tick();
    expect(closed()).toBe(false);

    await type(`${EDITED}# more\n`);
    await click('button.check-change');
    expect(closed()).toBe(true);
    await tick();
    await click('button.apply-change');
    expect(sent(WORKLOAD_YAML_APPLY)).toEqual([
      { id: HEALTHY.id, version: '41', text: `${EDITED}# more\n`, managed: false, agreed: true },
    ]);
  });

  it('changes a managed workload only with the box ticked', async () => {
    const { find, click, sent, fixture } = await checked(MANAGED);

    expect(find('.yaml-managed')).not.toBeNull();
    expect(find('.managed')).toBeNull();
    expect(find('button.copy-lines')).not.toBeNull();
    expect(find<HTMLButtonElement>('button.apply-change')?.disabled).toBe(true);

    find<HTMLInputElement>('phx-checkbox.anyway input')?.click();
    await settle(fixture);
    await click('button.apply-change');
    expect(sent(WORKLOAD_YAML_APPLY)).toEqual([expect.objectContaining({ managed: true })]);
  });

  it('asks for the box when only the server found the manager', async () => {
    const { find, click } = await checked(HEALTHY, {
      [WORKLOAD_YAML_APPLY]: failed('kube.workload.error.managed', {
        manager: 'Flux',
        name: 'apps',
      }),
    });

    await click('button.apply-change');
    expect(find('phx-checkbox.anyway')).not.toBeNull();
    expect(find<HTMLButtonElement>('button.apply-change')?.disabled).toBe(true);
  });

  it('keeps the text after an error of a line and opens a changed object after a question', async () => {
    const { find, click, store, confirm, sent } = await checked(HEALTHY, {
      [WORKLOAD_YAML_CHECK]: [
        failed('kube.workload.error.yaml_syntax', { line: 7 }),
        failed('kube.workload.error.yaml_changed'),
      ],
    });

    expect(find('.yaml-failed')?.textContent).toContain('kube.workload.error.yaml_syntax');
    expect(find('button.open-fresh')).toBeNull();

    await click('button.check-change');
    expect(store.text()).toBe(EDITED);
    confirm.mockResolvedValueOnce(false);
    await click('button.open-fresh');
    expect(store.text()).toBe(EDITED);

    await click('button.open-fresh');
    expect(store.text()).toBe(OPENED.text);
    expect(sent(WORKLOAD_YAML)).toHaveLength(2);
  });

  it('says that the answer of an apply was lost and does not repeat it', async () => {
    const { client, find, click, sent, store } = await checked(HEALTHY);
    client.dropping = WORKLOAD_YAML_APPLY;

    await click('button.apply-change');

    expect(find('.yaml-lost')).not.toBeNull();
    expect(find('button.apply-change')).toBeNull();
    expect(sent(WORKLOAD_YAML_APPLY)).toHaveLength(1);
    expect(store.text()).toBe(EDITED);
  });

  it('warns of unseen signs with their lines and leaves them in the text', async () => {
    const text = 'a: 1\nb: \u202E2\n\uFEFFc: 3\n';
    const { find, openTab, store } = await render(HEALTHY, {
      [WORKLOAD_YAML]: ok({ text, version: '41' }),
    });

    await openTab();

    expect(find('.unseen')?.textContent).toContain('kube.workload.view.yaml.unseen');
    expect(store.text()).toBe(text);
  });

  it('asks before an unapplied change is left and keeps it through a refresh', async () => {
    const { screen, store, confirm, leave, type, openTab, events, fixture, sent } =
      await render(HEALTHY);
    await openTab();
    await type(EDITED);

    events.next({ type: 'kube.workload.changed' } as KeelEvent);
    screen.load();
    await settle(fixture);
    expect(store.text()).toBe(EDITED);
    expect(sent(WORKLOAD_YAML)).toHaveLength(1);

    confirm.mockResolvedValue(false);
    await screen.selectTab(0);
    await screen.leave();
    const unload = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(unload);
    expect(screen.tab()).toBe('yaml');
    expect(leave).not.toHaveBeenCalled();
    expect(unload.defaultPrevented).toBe(true);

    confirm.mockResolvedValue(true);
    await screen.selectTab(0);
    expect(screen.tab()).toBe('overview');
    expect(store.opened()).toBeNull();
  });

  it('does not show the late answer of a check of an older text', async () => {
    const { client, find, click, type, openTab, fixture } = await render(HEALTHY);
    await openTab();
    await type(EDITED);
    client.holding = WORKLOAD_YAML_CHECK;
    await click('button.check-change');

    await type(`${EDITED}# more\n`);
    client.held[0].next(ok(CHECKED));
    client.held[0].complete();
    await settle(fixture);

    expect(find('keel-diff')).toBeNull();
    expect(find('button.apply-change')).toBeNull();
  });

  it('keeps the text out of the address, the storage and the console', async () => {
    const written: string[] = [];
    const keep = (...values: unknown[]) => void written.push(...values.map(String));
    jest.spyOn(Storage.prototype, 'setItem').mockImplementation(keep);
    for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) {
      jest.spyOn(console, level).mockImplementation(keep);
    }
    const { click } = await checked(HEALTHY);

    await click('button.apply-change');

    expect(written.join('\n')).not.toContain('sample-env-value');
    expect(window.location.href).not.toContain('sample-env-value');
  });

  it('shows a refusal or a lost answer of an apply on the tab the person moved to', async () => {
    const { client, find, click, screen, fixture } = await checked(HEALTHY);
    client.holding = WORKLOAD_YAML_APPLY;
    await click('button.apply-change');
    await screen.selectTab(0);

    client.held[0].next(failed('kube.workload.error.yaml_changed'));
    client.held[0].complete();
    await settle(fixture);

    expect(screen.tab()).toBe('overview');
    expect(find('.failed')?.textContent).toContain('kube.workload.error.yaml_changed');
  });

  it('agrees to leave the tab while a change is on its way', async () => {
    const { client, click, screen, agree } = await checked(HEALTHY);
    client.holding = WORKLOAD_YAML_APPLY;
    await click('button.apply-change');
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigate');
    expect(agree).not.toHaveBeenCalled();

    await screen.selectTab(0);

    expect(agree).toHaveBeenCalledTimes(1);
    expect(agree.mock.invocationCallOrder[0]).toBeLessThan(navigate.mock.invocationCallOrder[0]);
  });

  it('says that a sent change is already on its way when the page is closed', async () => {
    const { client, click, screen, confirm, leave } = await checked(HEALTHY);
    client.holding = WORKLOAD_YAML_APPLY;
    await click('button.apply-change');
    confirm.mockResolvedValue(false);

    await screen.leave();

    expect(confirm).toHaveBeenLastCalledWith(
      expect.objectContaining({ text: 'kube.workload.view.yaml.leaveText' }),
    );
    expect(leave).not.toHaveBeenCalled();
  });

  it('counts a change on its way as unsaved even with the text put back', async () => {
    const { client, click, type, screen, confirm, leave } = await checked(HEALTHY);
    client.holding = WORKLOAD_YAML_APPLY;
    await click('button.apply-change');
    await type(OPENED.text);
    confirm.mockResolvedValue(false);

    await screen.leave();

    expect(screen.unsaved()).toBe(true);
    expect(leave).not.toHaveBeenCalled();
  });

  it('gives the lines for Git with the path of each group, only for values the server named', () => {
    const resources = (memory: string) =>
      [
        'spec:',
        '  containers:',
        '  - image: web',
        '    name: web',
        '    resources:',
        '      limits:',
        `        memory: ${memory}`,
        '      requests:',
        `        memory: ${memory}`,
        '',
      ].join('\n');
    const change = (part: string) => ({
      path: `spec.containers[web].resources.${part}.memory`,
      before: '1Gi',
      after: '2Gi',
      others: [],
    });
    const both = [change('limits'), change('requests')];

    expect(gitLines(resources('1Gi'), resources('2Gi'), both)).toBe(
      [
        '# spec.containers[web].resources.limits',
        '        memory: 2Gi',
        '# spec.containers[web].resources.requests',
        '        memory: 2Gi',
      ].join('\n'),
    );
    expect(gitLines(resources('1Gi'), resources('2Gi'), [change('limits')])).toBeNull();
    expect(gitLines('a: 1\n', 'a: 1\nb: 2\n', both)).toBeNull();
  });
});
