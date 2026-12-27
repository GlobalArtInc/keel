import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, type CallOptions } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject } from 'rxjs';
import {
  CHOICE_ERROR,
  CLUSTER_CHECK,
  CLUSTER_CREATE,
  CLUSTER_MANIFEST,
  DOCUMENT_MAX,
  FILE_TOO_LARGE_ERROR,
  MANIFEST_DEBOUNCE_MS,
} from './cluster-connect/connect';
import { KubeClusterConnectComponent } from './cluster-connect/connect.component';
import { foundNamespaces } from './shared/namespaces.fixtures';

const ANSWER = 'kind: Secret\ndata:\n  token: c2VjcmV0LXRva2Vu\n';
const FILE = 'kind: Config\ncontexts: []\nusers: []\n';
const SERVER = 'https://198.51.100.80:6443';
const PROVED = 'https://198.51.100.81:6443';

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

function failed(error: CallError): Envelope {
  return { ok: false, error };
}

function manifest(text: string): Envelope {
  return ok({ manifest: text, applyCommand: 'kubectl apply', tokenCommand: 'kubectl get' });
}

const CHECKED = ok({
  server: SERVER,
  contexts: [],
  checks: [{ check: 'answers', namespace: null, result: 'yes', reason: null, version: '1.33.6' }],
  found: { nodes: 2, workloads: 9, managers: [{ manager: 'argo', workloads: 6 }] },
});

const CONTEXTS = ok({
  server: null,
  contexts: [
    { name: 'good', current: true, server: SERVER, reasons: [] },
    { name: 'bad', current: false, server: null, reasons: ['kube.cluster.error.context.exec'] },
  ],
  checks: [],
  found: null,
});

class HeldClient extends KeelMockClient {
  readonly held: Subject<Envelope>[] = [];
  holding: string | null = null;

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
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

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

function wait(ms: number): Promise<void> {
  return new Promise((done) => setTimeout(done, ms));
}

async function render(answers: Record<string, Envelope | Envelope[]> = {}, holding?: string) {
  const client = new HeldClient({
    answers: { [CLUSTER_MANIFEST]: manifest('kind: ServiceAccount'), ...answers },
  });
  client.holding = holding ?? null;
  const leave = jest.fn();
  TestBed.configureTestingModule({
    imports: [KubeClusterConnectComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: { leave } },
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: {}, client, principal: null, tabs: {} },
      },
    ],
  });
  const fixture = TestBed.createComponent(KubeClusterConnectComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  return { fixture, element, client, leave, screen: fixture.componentInstance };
}

function paste(target: Element | null, text: string): void {
  if (target === null) {
    throw new Error('nothing to paste into');
  }
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } });
  target.dispatchEvent(event);
}

function results(element: HTMLElement): (string | null)[] {
  return [...element.querySelectorAll('tr[data-check]')].map((row) =>
    row.getAttribute('data-result'),
  );
}

describe('the screen that connects a cluster', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('asks for the file again 400 ms after the last change and drops a late answer', async () => {
    const { client, screen } = await render({}, CLUSTER_MANIFEST);

    screen.access.setValue('work');
    screen.secrets.setValue(true);
    expect(client.callsOf(CLUSTER_MANIFEST)).toHaveLength(1);
    expect(screen.manifestFresh()).toBe(false);

    await wait(MANIFEST_DEBOUNCE_MS + 50);
    expect(client.callsOf(CLUSTER_MANIFEST).map((call) => call.params)).toEqual([
      { access: 'view', namespaces: [], secrets: false, terminal: false },
      { access: 'work', namespaces: [], secrets: true, terminal: false },
    ]);

    client.respond(1, manifest('kind: second'));
    client.respond(0, manifest('kind: first'));
    await wait(0);
    expect(screen.manifest.value).toBe('kind: second');
    expect(screen.manifestFresh()).toBe(true);
  });

  it('says what the level of work gives only while it is chosen', async () => {
    const { fixture, element, screen } = await render();
    expect(element.querySelector('.help.work')).toBeNull();

    screen.access.setValue('work');
    fixture.detectChanges();

    expect(element.querySelector('.help.work')?.textContent).toContain(
      'kube.cluster.access.workHint',
    );
  });

  it('sends the level chosen by its radio button', async () => {
    const { fixture, element, client, screen } = await render({ [CLUSTER_CREATE]: ok({}) });
    element
      .querySelector<HTMLInputElement>('[data-field="access"] [data-choice="work"] input')
      ?.click();
    screen.name.setValue('office-k8s');
    screen.server.setValue(SERVER);
    screen.answer.setValue(ANSWER);
    await settle(fixture);

    await screen.connect();

    expect(client.callsOf(CLUSTER_CREATE)[0].params).toMatchObject({ access: 'work' });
  });

  it('shows the error of a namespace at its field', async () => {
    const { element, screen } = await render({
      [CLUSTER_MANIFEST]: failed({
        code: 'validation',
        key: 'keel.error.validation',
        fields: [{ path: 'namespaces[0]', key: 'kube.cluster.error.namespace' }],
      }),
    });

    expect(screen.errors().namespaces).toBe('kube.cluster.error.namespace');
    expect(element.querySelector('[data-field="namespaces"]')?.textContent).toContain(
      'kube.cluster.error.namespace',
    );
    expect(screen.manifestMessage()).toBeNull();
  });

  it('removes the result of a check when a field changes, a late one included', async () => {
    const { fixture, element, client, screen } = await render({ [CLUSTER_CHECK]: CHECKED });
    screen.answer.setValue(ANSWER);

    await screen.check();
    await settle(fixture);
    expect(results(element)).toEqual(['yes']);
    expect(element.querySelector('[data-fact="nodes"]')?.textContent?.trim()).toBe('2');

    screen.server.setValue(SERVER);
    await settle(fixture);
    expect(results(element).every((result) => result === null)).toBe(true);

    client.holding = CLUSTER_CHECK;
    const late = screen.check();
    screen.namespaces.setValue(['shop']);
    client.respond(0, CHECKED);
    await expect(late).resolves.toBeNull();
    await settle(fixture);
    expect(results(element).every((result) => result === null)).toBe(true);
  });

  it('sends the terminal switch with a warning and a check line of its own', async () => {
    const { fixture, element, client, screen } = await render({}, CLUSTER_MANIFEST);
    const checks = () => screen.lines().map((line) => line.id);
    expect(checks()).not.toContain('terminal:');

    screen.terminal.setValue(true);
    await settle(fixture);

    expect(element.querySelector('.warning.terminal')).not.toBeNull();
    expect(checks()).toContain('terminal:');
    expect(screen.unsaved()).toBe(true);

    await wait(MANIFEST_DEBOUNCE_MS + 50);
    expect(client.callsOf(CLUSTER_MANIFEST).at(-1)?.params).toMatchObject({ terminal: true });
  });

  it('keeps the pasted key in memory only, clears it and opens the list', async () => {
    const printed = (['log', 'info', 'warn', 'debug'] as const).map((level) =>
      jest.spyOn(console, level),
    );
    const { fixture, element, client, leave, screen } = await render({
      [CLUSTER_CREATE]: ok({}),
    });

    paste(element.querySelector('phx-password.answer input'), ANSWER);
    expect(screen.answer.value).toBe(ANSWER);
    screen.name.setValue('office-k8s');
    screen.server.setValue(SERVER);
    await screen.connect();
    await settle(fixture);

    expect(client.callsOf(CLUSTER_CREATE).map((call) => call.params)).toEqual([
      {
        name: 'office-k8s',
        server: SERVER,
        way: 'account',
        answer: ANSWER,
        access: 'view',
        namespaces: [],
        secrets: false,
        terminal: false,
      },
    ]);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(screen.answer.value).toBe('');
    expect(window.location.href).not.toContain('c2VjcmV0');
    expect(window.localStorage.length + window.sessionStorage.length).toBe(0);
    for (const spy of printed) {
      expect(JSON.stringify(spy.mock.calls)).not.toContain('c2VjcmV0');
      spy.mockRestore();
    }

    screen.answer.setValue(ANSWER);
    fixture.destroy();
    expect(screen.answer.value).toBe('');
  });

  it('waits with the form and both buttons held until the cluster is connected', async () => {
    const { fixture, element, client, leave, screen } = await render({}, CLUSTER_CREATE);
    const button = (name: string) => element.querySelector<HTMLButtonElement>(`button.${name}`);
    screen.name.setValue('office-k8s');
    screen.answer.setValue(ANSWER);

    const connecting = screen.connect();
    await settle(fixture);
    expect(button('connect')?.disabled).toBe(true);
    expect(button('cancel')?.disabled).toBe(true);
    expect(element.querySelector('phx-form-sheet')?.getAttribute('aria-busy')).toBe('true');
    await screen.connect();
    expect(client.callsOf(CLUSTER_CREATE)).toHaveLength(1);

    client.respond(0, ok({}));
    await connecting;
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('puts an error at the field the server names and the rest above the form', async () => {
    const { fixture, element, leave, screen } = await render({
      [CLUSTER_CREATE]: [
        failed({
          code: 'conflict',
          key: 'kube.cluster.error.exists',
          fields: [{ path: 'name' }],
        }),
        failed({ code: 'internal', key: 'keel.error.internal' }),
      ],
    });
    screen.name.setValue('office-k8s');
    screen.answer.setValue(ANSWER);

    await screen.connect();
    await settle(fixture);
    expect(screen.errors().name).toBe('kube.cluster.error.exists');
    expect(element.querySelector('keel-findings')).toBeNull();

    await screen.connect();
    await settle(fixture);
    expect(screen.errors().name).toBeUndefined();
    expect(element.querySelector('keel-findings')?.textContent).toContain('keel.error.internal');
    expect(leave).not.toHaveBeenCalled();
  });

  it('asks which of two contexts to take and shows the address of the file', async () => {
    const { fixture, element, client, leave, screen } = await render({
      [CLUSTER_CHECK]: [
        CONTEXTS,
        ok({
          server: PROVED,
          contexts: [
            { name: 'good', current: true, server: SERVER, reasons: [] },
            {
              name: 'bad',
              current: false,
              server: null,
              reasons: ['kube.cluster.error.context.exec'],
            },
          ],
          checks: [
            { check: 'answers', namespace: null, result: 'yes', reason: null, version: '1.33.6' },
          ],
          found: null,
        }),
      ],
      [CLUSTER_CREATE]: [
        failed({ code: 'validation', key: CHOICE_ERROR, fields: [{ path: 'context' }] }),
        ok({}),
      ],
    });
    screen.wayControl.setValue('kubeconfig');
    screen.kubeconfig.setValue(FILE);
    screen.name.setValue('office-k8s');

    await screen.connect();
    await settle(fixture);
    expect(element.querySelector('[data-field="server"]')).toBeNull();
    expect(client.callsOf(CLUSTER_CHECK)).toHaveLength(1);
    expect(screen.errors().context).toBe(CHOICE_ERROR);
    const radios = [
      ...element.querySelectorAll<HTMLInputElement>('keel-kube-contexts input[type="radio"]'),
    ];
    expect(radios.map((radio) => radio.disabled)).toEqual([false, true]);
    expect(element.querySelector('[data-context="bad"]')?.textContent).toContain(
      'kube.cluster.error.context.exec',
    );

    const address = () => element.querySelector('[data-field="file-address"]');
    expect(address()).toBeNull();
    screen.context.setValue('good');
    await settle(fixture);
    expect(address()?.textContent).toContain(SERVER);
    await screen.check();
    await settle(fixture);
    expect(address()?.textContent).toContain(PROVED);
    await screen.connect();
    expect(client.callsOf(CLUSTER_CREATE)[1].params).toEqual({
      name: 'office-k8s',
      way: 'kubeconfig',
      kubeconfig: FILE,
      context: 'good',
      access: 'view',
      namespaces: [],
      secrets: false,
      terminal: false,
    });
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('offers what to read after a check and sends it with the cluster alone', async () => {
    const found = { nodes: 2, workloads: 9, managers: [], namespaces: foundNamespaces(9) };
    const { fixture, element, client, screen } = await render({ [CLUSTER_CREATE]: ok({}) });
    screen.name.setValue('office-k8s');
    screen.answer.setValue(ANSWER);
    await settle(fixture);
    expect(element.querySelector('keel-kube-reads')).toBeNull();
    expect(screen.unsaved()).toBe(true);

    client.holding = CLUSTER_CHECK;
    const checking = screen.check();
    client.respond(
      0,
      ok({
        server: SERVER,
        contexts: [],
        checks: [
          { check: 'answers', namespace: null, result: 'yes', reason: null, version: '1.33.6' },
        ],
        found,
      }),
    );
    await checking;
    await settle(fixture);
    expect(element.querySelector('keel-kube-reads')).not.toBeNull();

    screen.readMode.setValue('only');
    await settle(fixture);
    expect(screen.connectable()).toBe(false);
    screen.readNames.setValue(['data']);
    await settle(fixture);
    await screen.connect();

    expect(client.callsOf(CLUSTER_CHECK)[0].params).not.toHaveProperty('reads');
    expect(client.callsOf(CLUSTER_CREATE)[0].params).toMatchObject({
      reads: { mode: 'only', namespaces: ['data'] },
    });
    expect(screen.unsaved()).toBe(false);
  });

  it('reads a chosen file and refuses one that is too large', async () => {
    const { screen } = await render();
    screen.wayControl.setValue('kubeconfig');
    const chosen = (file: File) => ({ target: { files: [file], value: '' } }) as unknown as Event;

    await screen.pickFile(chosen(new File([FILE], 'config')));
    expect(screen.kubeconfig.value).toBe(FILE);

    await screen.pickFile(chosen(new File([new Uint8Array(DOCUMENT_MAX + 1)], 'config')));
    expect(screen.errors().kubeconfig).toBe(FILE_TOO_LARGE_ERROR);
    expect(screen.kubeconfig.value).toBe(FILE);
  });
});
