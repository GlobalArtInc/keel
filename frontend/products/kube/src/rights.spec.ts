import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient } from '@globalart/keel/client';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { CLUSTER_RECHECK } from './cluster/cluster';
import { CLUSTER_RIGHTS, type ClusterRights } from './rights/rights';
import { KubeRightsComponent } from './rights/rights.component';
import { FILE_ACCOUNT, OWN, WITHOUT_OWN_KINDS } from './rights/rights.fixtures';

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(rights: ClusterRights, answers: Record<string, Envelope> = {}) {
  const client = new KeelMockClient({
    answers: { [CLUSTER_RIGHTS]: ok(rights), ...answers },
    descriptors: [{ name: CLUSTER_RECHECK } as Descriptor],
  });
  TestBed.configureTestingModule({
    imports: [KubeRightsComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: { leave: jest.fn() } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: 'kc_1' } } },
    ],
  });
  const fixture = TestBed.createComponent(KubeRightsComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  return { client, fixture, find, screen: fixture.componentInstance };
}

describe('the screen of the rights in a cluster', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('gives the command and the file of the account of Keel', async () => {
    const { client, find, screen } = await render(OWN);

    expect(client.callsOf(CLUSTER_RIGHTS)[0].params).toEqual({ cluster: 'kc_1' });
    expect(find('.place')?.textContent?.trim()).toBe(OWN.name);
    expect(find('.apply-command code')?.textContent).toBe(OWN.applyCommand);
    expect(find('.cleanup-command code')?.textContent).toBe(OWN.cleanupCommand);
    expect(find('.cleanup .hint')?.textContent).toContain('kube.cluster.rights.cleanup_hint');
    expect(screen.manifest.value).toBe(OWN.manifest);
    expect(find('.custom-unknown')).toBeNull();
  });

  it('says that the own kinds of the cluster are left out', async () => {
    const { find } = await render(WITHOUT_OWN_KINDS);

    expect(find('.custom-unknown')?.textContent).toContain('kube.cluster.rights.custom_unknown');
  });

  it('gives no command for an account from a kubeconfig file', async () => {
    const { find } = await render(FILE_ACCOUNT);

    expect(find('.foreign')?.textContent).toContain('kube.cluster.rights.foreign');
    expect(find('.apply-command')).toBeNull();
    expect(find('.cleanup-command')).toBeNull();
    expect(find('keel-kube-manifest')).toBeNull();
    expect(find('button.recheck')).not.toBeNull();
  });

  it('checks the cluster again and shows why it did not answer', async () => {
    const { client, fixture, find, screen } = await render(OWN, {
      [CLUSTER_RECHECK]: ok({
        id: 'kc_1',
        state: 'silent',
        answered: false,
        reason: 'kube.cluster.error.timeout',
        notices: ['The cluster did not answer in time'],
      }),
    });

    await screen.recheck();
    await settle(fixture);

    expect(client.callsOf(CLUSTER_RECHECK).map((call) => call.params)).toEqual([{ id: 'kc_1' }]);
    expect(find('.unanswered')?.textContent).toContain('did not answer');
    expect(client.callsOf(CLUSTER_RIGHTS)).toHaveLength(2);
  });
});
