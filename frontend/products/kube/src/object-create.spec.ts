import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelI18n, type CallOptions } from '@globalart/keel/client';
import type { Envelope, Messages } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject, throwError } from 'rxjs';
import {
  CLUSTER_OPTIONS,
  CREATE,
  CREATE_CHECK,
  CREATE_START,
  blockedBanner,
  objectItem,
  restOf,
  type Outcome,
} from './object-create/create';
import { KubeCreateComponent } from './object-create/create.component';
import {
  AGENT,
  CLUSTERS,
  CLUSTER_ID,
  NAMESPACES,
  OPENING,
  RISKY_CHECK,
  SAMPLE,
  answered,
  object,
  ok,
  started,
} from './object-create/create.fixtures';
import { KubeCreateStore } from './object-create/create.store';
import { NAMESPACE_OPTIONS } from './shared/namespaces';

const EN = resolve(__dirname, '../../../../products/kube/crates/kube-clusters/i18n/en.json');

const THREE = `kind: ConfigMap
metadata: {name: one}
---
# about the second
kind: ConfigMap
metadata: {name: two}
---
kind: Service
metadata: {name: three}
`;

const READY = answered([object('ConfigMap', 'a', 'ready')]);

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

async function render(
  answers: Record<string, Envelope | Envelope[]> = {},
  params: Record<string, string> = { cluster: CLUSTER_ID },
) {
  const client = new HeldClient({
    answers: {
      [CREATE_START]: ok(started()),
      [CREATE_CHECK]: ok(READY),
      [NAMESPACE_OPTIONS]: ok(NAMESPACES),
      [CLUSTER_OPTIONS]: ok(CLUSTERS),
      ...answers,
    },
    catalogue: { lang: 'en', messages: JSON.parse(readFileSync(EN, 'utf8')) as Messages },
  });
  const navigation = { screen: jest.fn(), replace: jest.fn(), leave: jest.fn() };
  TestBed.configureTestingModule({
    imports: [KubeCreateComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: navigation },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params } },
    ],
  });
  await TestBed.inject(KeelI18n).load('en');
  const confirm = jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(false);
  const fixture = TestBed.createComponent(KubeCreateComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const store = fixture.debugElement.query(By.css('.page')).injector.get(KubeCreateStore);
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const text = (selector: string) => find(selector)?.textContent?.replace(/\s+/g, ' ').trim();
  const press = async (selector: string) => {
    find<HTMLButtonElement>(selector)?.click();
    await settle(fixture);
  };
  return { client, navigation, confirm, fixture, store, find, text, press };
}

describe('the screen that creates objects from YAML', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
  });

  it('asks which cluster when none is given and opens for the picked one', async () => {
    const { client, store, fixture, find } = await render({}, {});
    expect(find('.clusters')).not.toBeNull();
    expect(client.callsOf(CREATE_START)).toHaveLength(0);

    store.picked.setValue(CLUSTER_ID);
    await settle(fixture);

    expect(client.callsOf(CREATE_START)[0].params).toEqual({ cluster: CLUSTER_ID });
    expect(find('phx-code-editor')).not.toBeNull();
  });

  it.each(['text', 'namespace'])('drops the check when the %s changes', async (changed) => {
    const { store, fixture, find, press } = await render({ [CREATE_CHECK]: ok(RISKY_CHECK) });
    await press('button.check');
    store.agreed.set(true);
    await settle(fixture);
    expect(find<HTMLButtonElement>('button.create')?.disabled).toBe(false);

    if (changed === 'text') {
      store.editor.setValue(`${SAMPLE}\n`);
    } else {
      store.home.setValue('data');
    }
    await settle(fixture);

    expect(find('button.create')).toBeNull();
    expect(store.agreed()).toBe(false);
  });

  it('does not show the answer about a text that was edited since', async () => {
    const { client, store, fixture, find, press } = await render();
    client.holding = CREATE_CHECK;
    await press('button.check');

    store.editor.setValue('kind: Service');
    expect(store.checkable()).toBe(true);
    await settle(fixture);
    await press('button.check');
    client.held[0].next(ok(READY));
    client.held[0].complete();
    await settle(fixture);

    expect(find('[data-line]')).toBeNull();
    expect(store.checking()).toBe(true);

    client.held[1].next(ok(READY));
    client.held[1].complete();
    await settle(fixture);

    expect(find('[data-line]')).not.toBeNull();
    expect(store.checking()).toBe(false);
  });

  it.each([
    ['a risk', RISKY_CHECK],
    [
      'a mark of another program',
      answered([object('ConfigMap', 'a', 'ready', { manager: 'Argo CD (shop)' })]),
    ],
  ])('asks for consent to %s and sends it once', async (_name, checked) => {
    const { client, store, fixture, find, text, press } = await render({
      [CREATE_START]: ok(started({ text: AGENT })),
      [CREATE_CHECK]: ok(checked),
    });
    await press('button.check');
    expect(text('.announce')).toBe('Some objects need your consent.');
    expect(find<HTMLButtonElement>('button.create')?.disabled).toBe(true);

    store.agreed.set(true);
    await settle(fixture);
    client.holding = CREATE;
    void store.create();
    void store.create();

    expect(client.callsOf(CREATE).map((call) => call.params)).toEqual([
      { cluster: CLUSTER_ID, namespace: 'shop-prod', text: AGENT, agreed: true },
    ]);
    expect(store.unsaved()).toBe(true);
  });

  it('stays in the editor when nothing passed the check of the creation', async () => {
    const taken = answered([object('Deployment', 'checkout', 'exists', { open: OPENING })]);
    const { navigation, find, text, press } = await render({ [CREATE]: ok(taken) });
    await press('button.check');
    expect(text('.announce')).toBe('The object can be created.');
    await press('button.create');

    expect(find('phx-code-editor')).not.toBeNull();
    expect(document.activeElement).toBe(find('button.check'));
    expect(text('.blocked strong')).toBe('Deployment checkout already exists in shop-prod.');
    expect(text('.notes li')).toBe('Open it to see it or to change its YAML');
    await press('button.open-existing');
    expect(navigation.screen).toHaveBeenCalledWith(OPENING);
  });

  it('opens the page of the only object it created', async () => {
    const one = answered([object('ConfigMap', 'a', 'created', { open: OPENING })]);
    const { store, navigation, press } = await render({ [CREATE]: ok(one) });
    await press('button.check');
    await press('button.create');

    expect(navigation.replace).toHaveBeenCalledWith(OPENING);
    expect(store.unsaved()).toBe(false);
  });

  it.each([
    [
      1,
      '# about the second\nkind: ConfigMap\nmetadata: {name: two}\n---\nkind: Service\nmetadata: {name: three}',
    ],
    [4, 'kind: ConfigMap\nmetadata: {name: one}\n---\nkind: Service\nmetadata: {name: three}'],
    [
      8,
      'kind: ConfigMap\nmetadata: {name: one}\n---\n# about the second\nkind: ConfigMap\nmetadata: {name: two}',
    ],
  ])('keeps all but the object created from line %d', (created, rest) => {
    const places = [
      [1, 2],
      [4, 6],
      [8, 9],
    ];
    const objects = places.map(([line, endLine]) =>
      object('ConfigMap', 'a', line === created ? 'created' : 'unsent', { line, endLine }),
    );

    expect(restOf(THREE, objects)).toBe(rest);
  });

  it('shows a partial result and gives back what was not created', async () => {
    const partly = answered([
      object('ConfigMap', 'one', 'created', { line: 1, endLine: 2 }),
      object('ConfigMap', 'two', 'refused', { line: 4, endLine: 6, reason: 'quota' }),
      object('Service', 'three', 'unsent', { line: 8, endLine: 9 }),
    ]);
    const { store, find, text, press } = await render({
      [CREATE_START]: ok(started({ text: THREE })),
      [CREATE_CHECK]: ok(
        answered([
          object('ConfigMap', 'one', 'ready'),
          object('ConfigMap', 'two', 'ready'),
          object('Service', 'three', 'ready'),
        ]),
      ),
      [CREATE]: ok(partly),
    });
    await press('button.check');
    await press('button.create');

    expect(text('.summary')).toContain(
      '1 of 3 objects are created. ConfigMap two was refused, so the rest were not sent.',
    );
    expect(document.activeElement).toBe(find('.actions .edit-rest'));
    await press('button.edit-rest');
    expect(store.editor.value).toBe(
      '# about the second\nkind: ConfigMap\nmetadata: {name: two}\n---\nkind: Service\nmetadata: {name: three}',
    );
  });

  it('says it is not known what happened when the answer is lost and sends nothing again', async () => {
    const { client, find, press } = await render();
    await press('button.check');
    client.dropping = CREATE;
    await press('button.create');

    expect(find('phx-banner.lost')).not.toBeNull();
    expect(find('button.create')).toBeNull();
    expect(client.callsOf(CREATE)).toHaveLength(1);
  });

  it.each([
    ['keel.error.timeout', '.lost'],
    ['kube.object.create.error.silent', '.failed'],
  ])('reads %s by its key and keeps after an edit only what is unknown', async (key, banner) => {
    const { store, fixture, find, press } = await render({
      [CREATE]: { ok: false, error: { code: 'unavailable', key } },
    });
    await press('button.check');
    await press('button.create');
    expect(find(`phx-banner${banner}`)).not.toBeNull();

    store.editor.setValue('kind: Service');
    await settle(fixture);

    expect(find(`phx-banner${banner}`) !== null).toBe(banner === '.lost');
  });

  it('does not count the created when the only object is lost', async () => {
    const lost = answered([object('ConfigMap', 'a', 'lost')]);
    const { text, press } = await render({ [CREATE]: ok(lost) });
    await press('button.check');
    await press('button.create');

    expect(text('.summary strong')).toBe('It is not known whether anything was created.');
  });

  it('stops saying that nothing was created once something was sent, until cleared', async () => {
    const taken = answered([object('Deployment', 'checkout', 'exists')]);
    const { client, text, press } = await render({ [CREATE_CHECK]: [ok(READY), ok(taken)] });
    await press('button.check');
    client.dropping = CREATE;
    await press('button.create');
    await press('button.check');
    expect(text('.blocked')).toContain('It is left as it is.');
    expect(text('.blocked')).not.toContain('nothing has been created');

    await press('button.clear');
    await press('button.check');

    expect(text('.blocked')).toContain('nothing has been created');
  });

  it.each<[Outcome[], boolean, string]>([
    [['exists', 'refused'], false, 'kube.object.create.view.nothingYet'],
    [['exists', 'refused'], true, 'kube.object.create.view.takeOut'],
    [['refused', 'refused'], true, ''],
  ])('says under several objects %j, sent before: %s', (outcomes, sent, said) => {
    const made = answered(outcomes.map((outcome) => object('ConfigMap', 'a', outcome)));

    expect(blockedBanner(made, sent, (key) => key)?.text).toBe(said);
  });

  it('shows why a retry from the refusal failed', async () => {
    const silent = started({
      refusal: { reason: 'silent', title: 'The cluster does not answer', text: '' },
    });
    const failed: Envelope = {
      ok: false,
      error: { code: 'unavailable', key: 'keel.error.unavailable' },
    };
    const { find, press } = await render({ [CREATE_START]: [ok(silent), failed] });
    expect(find('.failed-again')).toBeNull();

    await press('button.retry');

    expect(find('.failed-again')).not.toBeNull();
  });

  it('reads the clusters again after they could not be read', async () => {
    const failed: Envelope = {
      ok: false,
      error: { code: 'unavailable', key: 'keel.error.unavailable' },
    };
    const { find, press } = await render({ [CLUSTER_OPTIONS]: [failed, ok(CLUSTERS)] }, {});
    expect(find('.clusters-unread')).not.toBeNull();

    await press('.clusters-unread button');

    expect(find('.clusters-unread')).toBeNull();
  });

  it('holds only an edited text and asks before it is cleared', async () => {
    const { store, confirm } = await render();
    expect(store.unsaved()).toBe(false);

    store.editor.setValue('kind: Service');
    expect(store.unsaved()).toBe(true);
    await store.clear();
    expect(store.editor.value).toBe('kind: Service');

    confirm.mockResolvedValue(true);
    await store.clear();
    expect(store.editor.value).toBe(SAMPLE);
    expect(store.unsaved()).toBe(false);
  });

  it('repeats a warning of the cluster as its words and a phrase about a Secret as it is', () => {
    const notes = ['ConfigMap', 'Secret'].map((kind) => {
      const warned = object(kind, 'a', 'ready', { warnings: ['odd'] });
      return objectItem(warned, (key) => key).notes[0]?.text;
    });
    expect(notes).toEqual(['kube.object.create.warns', 'odd']);
  });
});
