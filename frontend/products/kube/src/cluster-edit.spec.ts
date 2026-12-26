import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient } from '@globalart/keel/client';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { CLUSTER_MANIFEST } from './cluster-connect/connect';
import { CLUSTER_EDIT } from './cluster/cluster';
import { CLUSTER_EDIT_CHECK, CLUSTER_GET } from './cluster-edit/edit';
import { KubeClusterEditComponent } from './cluster-edit/edit.component';
import {
  ALLOWED,
  ANSWER,
  EXAMINED,
  KUBECONFIG,
  NARROWED,
  PEM,
  STORED,
  UNCHANGED,
} from './cluster-edit/edit.fixtures';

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
  answers: Record<string, Envelope | Envelope[]> = {},
  descriptors: Descriptor[] = ALLOWED,
) {
  const client = new KeelMockClient({
    answers: {
      [CLUSTER_GET]: ok(STORED),
      [CLUSTER_MANIFEST]: ok({ manifest: '', applyCommand: '', tokenCommand: 'kubectl get' }),
      ...answers,
    },
    descriptors,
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
      },
    ]);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('sends the fields of the chosen variants and no others', async () => {
    const { client, screen } = await render({ [CLUSTER_EDIT_CHECK]: ok(EXAMINED) });
    const sent = () => client.callsOf(CLUSTER_EDIT_CHECK).at(-1)?.params;
    const rest = { id: STORED.id, access: 'work', secrets: false };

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

  it('is read only and says why without the right to manage clusters', async () => {
    const { element, find, screen } = await render({}, []);

    expect(find('.read-only')?.textContent).toContain('kube.edit.readOnly');
    expect(find<HTMLInputElement>('[data-field="name"] input')?.disabled).toBe(true);
    const radios = [...element.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
    expect(radios.every((radio) => radio.disabled)).toBe(true);
    expect(find('button.save')).toBeNull();
    expect(find('button.check')).toBeNull();
    expect(screen.unsaved()).toBe(false);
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
