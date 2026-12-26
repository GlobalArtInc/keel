import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient } from '@globalart/keel/client';
import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { CLUSTER_MANIFEST } from './cluster-connect/connect';
import { CLUSTER_EDIT } from './cluster/cluster';
import { CLUSTER_EDIT_CHECK, CLUSTER_GET } from './cluster-edit/edit';
import { KubeClusterEditComponent } from './cluster-edit/edit.component';
import {
  ANSWER,
  EXAMINED,
  KUBECONFIG,
  NARROWED,
  PEM,
  STORED,
  UNCHANGED,
} from './cluster-edit/edit.fixtures';
import { NAMESPACE_OPTIONS } from './shared/namespaces';
import { namespaceOptions } from './shared/namespaces.fixtures';

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(answers: Record<string, Envelope | Envelope[]> = {}) {
  const client = new KeelMockClient({
    answers: {
      [CLUSTER_GET]: ok(STORED),
      [CLUSTER_MANIFEST]: ok({ manifest: '', applyCommand: '', tokenCommand: 'kubectl get' }),
      ...answers,
    },
  });
  const leave = jest.fn();
  const confirm = jest.fn().mockResolvedValue(false);
  TestBed.configureTestingModule({
    imports: [KubeClusterEditComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: { leave, screen: jest.fn() } },
      { provide: PhxConfirmService, useValue: { confirm } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { id: STORED.id } } },
    ],
  });
  const fixture = TestBed.createComponent(KubeClusterEditComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const screen = fixture.componentInstance;
  return { fixture, element, find, client, leave, confirm, screen };
}

describe('the screen that edits a cluster', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('saves a new name alone without anything pasted and goes back', async () => {
    const { fixture, client, leave, screen } = await render({ [CLUSTER_EDIT]: ok(UNCHANGED) });

    screen.name.setValue('shop');
    await screen.save();
    await settle(fixture);

    expect(client.callsOf(CLUSTER_EDIT).map((call) => call.params)).toEqual([
      {
        id: STORED.id,
        name: 'shop',
        server: STORED.server,
        authority: 'keep',
        key: 'keep',
        access: 'work',
        scope: 'all',
        secrets: false,
        terminal: false,
      },
    ]);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('sends the fields of the chosen variants and no others', async () => {
    const { client, screen } = await render({ [CLUSTER_EDIT_CHECK]: ok(EXAMINED) });
    const sent = () => client.callsOf(CLUSTER_EDIT_CHECK).at(-1)?.params;
    const rest = { id: STORED.id, access: 'work', secrets: false, terminal: false };

    screen.authority.setValue('new');
    screen.certificate.setValue(PEM);
    screen.choice.setValue('token');
    screen.answer.setValue(ANSWER);
    screen.scope.setValue('named');
    screen.namespaces.setValue(['shop']);
    await screen.check();
    expect(sent()).toEqual({
      ...rest,
      server: STORED.server,
      authority: 'new',
      certificate: PEM,
      key: 'new',
      way: 'account',
      answer: ANSWER,
      scope: 'named',
      namespaces: ['shop'],
    });

    screen.authority.setValue('keep');
    screen.scope.setValue('all');
    screen.choice.setValue('file');
    screen.kubeconfig.setValue(KUBECONFIG);
    await screen.check();
    expect(sent()).toEqual({
      ...rest,
      authority: 'keep',
      key: 'new',
      way: 'kubeconfig',
      kubeconfig: KUBECONFIG,
      scope: 'all',
    });
  });

  it('shows the checks under the form, saves nothing and drops them on a change', async () => {
    const { fixture, element, find, client, screen } = await render({
      [CLUSTER_EDIT_CHECK]: ok(EXAMINED),
    });
    expect(find('keel-kube-checks')).toBeNull();

    await screen.check();
    await settle(fixture);
    expect(element.querySelectorAll('tr[data-check]')).toHaveLength(EXAMINED.checks.length);
    expect(screen.server.value).toBe(STORED.server);
    expect(client.callsOf(CLUSTER_EDIT)).toHaveLength(0);

    screen.secrets.setValue(true);
    await settle(fixture);
    expect(find('keel-kube-checks')).toBeNull();
  });

  it('puts an error of the server at its field and keeps what was typed', async () => {
    const { fixture, find, leave, screen } = await render({
      [CLUSTER_EDIT]: {
        ok: false,
        error: {
          code: 'validation',
          key: 'kube.cluster.error.certificate.authority',
          fields: [{ path: 'certificate' }],
        },
      },
    });
    screen.authority.setValue('new');
    screen.certificate.setValue(PEM);
    screen.answer.setValue(ANSWER);
    await settle(fixture);

    await screen.save();
    await settle(fixture);

    expect(find('[data-field="certificate"]')?.textContent).toContain(
      'kube.cluster.error.certificate.authority',
    );
    expect(screen.certificate.value).toBe(PEM);
    expect(leave).not.toHaveBeenCalled();
  });

  it('shows the commands after the rights changed and forgets what was pasted', async () => {
    const { fixture, element, find, leave, screen } = await render({
      [CLUSTER_EDIT]: ok(NARROWED),
    });
    screen.choice.setValue('token');
    screen.answer.setValue(ANSWER);
    screen.access.setValue('view');

    await screen.save();
    await settle(fixture);

    expect(leave).not.toHaveBeenCalled();
    expect(find('.cleanup-command code')?.textContent).toBe(NARROWED.cleanupCommand[0]);
    expect(find('.apply-command code')?.textContent).toBe(NARROWED.applyCommand);
    expect(element.querySelector('.save')).toBeNull();
    expect(screen.answer.value).toBe('');
    expect(screen.unsaved()).toBe(false);
    expect(window.location.href).not.toContain('c2VjcmV0');
    expect(window.localStorage.length + window.sessionStorage.length).toBe(0);
    find('button.done')?.click();
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it.each([
    [false, 'kube.cluster.rights.custom_unknown'],
    [true, undefined],
  ])('says next to the command whether own kinds are known: %s', async (customKnown, said) => {
    const { fixture, find, screen } = await render({
      [CLUSTER_EDIT]: ok({ ...NARROWED, customKnown }),
    });
    screen.access.setValue('view');

    await screen.save();
    await settle(fixture);

    expect(find('.apply-command')).not.toBeNull();
    expect(find('.custom-unknown')?.textContent?.trim()).toBe(said);
  });

  it('takes a new key with another certificate authority and gives the choice back', async () => {
    const { fixture, find, screen } = await render();
    const pick = async (choice: string) => {
      find(`[data-field="authority"] [data-choice="${choice}"] input`)?.click();
      await settle(fixture);
    };
    const keep = () => find<HTMLInputElement>('[data-field="key"] [data-choice="keep"] input');
    const reason = 'kube.cluster.error.new_key';

    await pick('new');
    expect(screen.choice.value).toBe('token');
    expect(keep()?.disabled).toBe(true);
    expect(find('[data-field="key"]')?.textContent).toContain(reason);

    await pick('keep');
    expect(screen.choice.value).toBe('keep');
    expect(keep()?.disabled).toBe(false);
    expect(find('[data-field="key"]')?.textContent).not.toContain(reason);
  });

  it('sends what Keel reads only when it was changed', async () => {
    const { fixture, element, client, screen } = await render({
      [CLUSTER_EDIT]: ok(UNCHANGED),
      [NAMESPACE_OPTIONS]: ok(namespaceOptions(5)),
    });
    expect(client.callsOf(NAMESPACE_OPTIONS)).toHaveLength(0);

    screen.readMode.setValue('except');
    await settle(fixture);
    expect(client.callsOf(NAMESPACE_OPTIONS).map((call) => call.params)).toEqual([
      { scope: { cluster: STORED.id, all: true }, limit: 1000 },
    ]);
    expect(element.querySelector<HTMLButtonElement>('button.save')?.disabled).toBe(true);

    screen.readNames.setValue(['data']);
    await settle(fixture);
    expect(element.querySelector('[data-field="reads"] .summary')?.textContent).toMatch(
      /kube\.cluster\.reads\.removed\s+kube\.cluster\.reads\.rights/,
    );
    expect(screen.unsaved()).toBe(true);
    await screen.save();

    expect(client.callsOf(CLUSTER_EDIT)[0].params).toMatchObject({
      reads: { mode: 'except', namespaces: ['data'] },
    });
  });

  it('asks for names by hand when they cannot be listed', async () => {
    const { fixture, element, screen } = await render({
      [NAMESPACE_OPTIONS]: { ok: false, error: { code: 'forbidden', key: 'keel.error.forbidden' } },
    });

    screen.readMode.setValue('only');
    await settle(fixture);

    const field = element.querySelector('[data-field="reads"]');
    expect(field?.querySelector('phx-tags-field')).not.toBeNull();
    expect(field?.querySelector('.reason')?.textContent).toContain('kube.cluster.reads.unlisted');
  });

  it('counts the terminal switch as a change, lists its check and sends it', async () => {
    const { fixture, element, find, client, screen } = await render({
      [CLUSTER_EDIT_CHECK]: ok(EXAMINED),
    });
    expect(find('.warning.terminal')).toBeNull();

    screen.terminal.setValue(true);
    await settle(fixture);

    expect(screen.unsaved()).toBe(true);
    expect(find('.warning.terminal')).not.toBeNull();
    expect(screen.lines().map((line) => line.id)).toContain('terminal:');

    await screen.check();
    await settle(fixture);

    expect(client.callsOf(CLUSTER_EDIT_CHECK)[0].params).toMatchObject({ terminal: true });
    expect(element.querySelectorAll('tr[data-check]')).toHaveLength(EXAMINED.checks.length);
  });

  it('asks before it throws unsaved input away', async () => {
    const { fixture, find, leave, confirm, screen } = await render();
    expect(screen.unsaved()).toBe(false);

    screen.choice.setValue('token');
    screen.answer.setValue(ANSWER);
    expect(screen.unsaved()).toBe(true);

    find('button.cancel')?.click();
    await settle(fixture);
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(leave).not.toHaveBeenCalled();

    confirm.mockResolvedValue(true);
    find('button.cancel')?.click();
    await settle(fixture);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(screen.answer.value).toBe('');
  });
});
