import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient } from '@globalart/keel/client';
import type { Envelope } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { CLUSTER_GET } from './cluster-edit/edit';
import {
  CHART_FLUX,
  REPOSITORY_CREATE,
  REPOSITORY_EDIT,
  REPOSITORY_GET,
  type FluxRepositories,
} from './charts/repository';
import { KubeChartRepositoryComponent } from './charts/repository.component';
import { FLUX_CLUSTER, FLUX_REPOSITORIES, STORED_REPOSITORY } from './charts/repository.fixtures';

const PASSWORD = 'example-password';

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  params: Record<string, string>,
  answers: Record<string, Envelope> = {},
  flux: FluxRepositories = FLUX_REPOSITORIES,
) {
  const client = new KeelMockClient({
    answers: {
      [CHART_FLUX]: okEnvelope(flux),
      [CLUSTER_GET]: okEnvelope({ name: 'production' }),
      [REPOSITORY_GET]: okEnvelope(STORED_REPOSITORY),
      [REPOSITORY_CREATE]: okEnvelope({ id: STORED_REPOSITORY.id }),
      [REPOSITORY_EDIT]: okEnvelope({ id: STORED_REPOSITORY.id }),
      ...answers,
    },
  });
  const leave = jest.fn();
  TestBed.configureTestingModule({
    imports: [KubeChartRepositoryComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: { leave, screen: jest.fn() } },
      { provide: PhxConfirmService, useValue: { confirm: jest.fn() } },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params } },
    ],
  });
  const fixture = TestBed.createComponent(KubeChartRepositoryComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const screen = fixture.componentInstance;
  return { fixture, find, client, leave, screen };
}

describe('the form of a chart repository', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('fills the form from a repository of Flux and sends nothing', async () => {
    const { fixture, find, client, screen } = await render({ cluster: FLUX_CLUSTER });
    expect(screen.unsaved()).toBe(false);
    screen.login.setValue('keel');
    screen.password.setValue(PASSWORD);

    find<HTMLButtonElement>('[data-flux="metrics"] button.take')?.click();
    await settle(fixture);
    expect([screen.kind.value, screen.name.value, screen.url.value]).toEqual([
      'index',
      'metrics',
      'https://metrics.example.com/charts',
    ]);
    expect([screen.login.value, screen.password.value]).toEqual(['', '']);

    find<HTMLButtonElement>('[data-flux="shop"] button.take')?.click();
    await settle(fixture);

    expect([screen.kind.value, screen.url.value]).toEqual([
      'oci',
      'oci://registry.example.com/charts/',
    ]);
    expect(find('[data-flux="platform"] button')).toBeNull();
    expect(screen.unsaved()).toBe(true);
    expect(client.callsOf(REPOSITORY_CREATE)).toHaveLength(0);
  });

  it.each([
    ['nothing is found', { refusal: null, items: [] }],
    ['there is no Flux', { refusal: { reason: 'absent', title: 'No', text: 'No' }, items: [] }],
  ] satisfies [string, FluxRepositories][])('shows no block of Flux when %s', async (_, flux) => {
    const { find } = await render({ cluster: FLUX_CLUSTER }, {}, flux);

    expect(find('keel-kube-chart-flux')?.textContent?.trim()).toBe('');
  });

  it('tells a refusal of Flux in one line', async () => {
    const { find } = await render(
      { cluster: FLUX_CLUSTER },
      {},
      { refusal: { reason: 'outside', title: 'Closed', text: 'Not allowed' }, items: [] },
    );

    expect(find('keel-kube-chart-flux .refused')?.textContent).toContain('Not allowed');
    expect(find('keel-kube-chart-flux table')).toBeNull();
  });

  it('clears the password once sent and puts an error at its field', async () => {
    const { fixture, find, client, leave, screen } = await render(
      {},
      {
        [REPOSITORY_CREATE]: errorEnvelope({
          code: 'validation',
          key: 'kube.chart.error.login',
          fields: [{ path: 'password' }],
        }),
      },
    );
    screen.name.setValue('shop');
    screen.url.setValue(STORED_REPOSITORY.url);
    screen.login.setValue('keel');
    screen.password.setValue(PASSWORD);

    await screen.save();
    await settle(fixture);

    expect(client.callsOf(REPOSITORY_CREATE)[0].params).toEqual({
      name: 'shop',
      kind: 'index',
      url: STORED_REPOSITORY.url,
      login: 'keel',
      password: PASSWORD,
    });
    expect(screen.password.value).toBe('');
    expect(find('[data-field="password"]')?.textContent).toContain('kube.chart.error.login');
    expect(find<HTMLButtonElement>('button.save')?.disabled).toBe(true);
    expect(leave).not.toHaveBeenCalled();
  });

  it('keeps the stored password when none is typed', async () => {
    const { client, leave, screen } = await render({ id: STORED_REPOSITORY.id });
    expect(screen.unsaved()).toBe(false);

    screen.name.setValue('storefront');
    await screen.save();

    expect(client.callsOf(REPOSITORY_EDIT)[0].params).toEqual({
      id: STORED_REPOSITORY.id,
      name: 'storefront',
      url: STORED_REPOSITORY.url,
      login: 'keel',
    });
    expect(leave).toHaveBeenCalledTimes(1);
    expect(screen.unsaved()).toBe(false);
  });

  it('asks for the password again for another host', async () => {
    const { fixture, client, screen } = await render({ id: STORED_REPOSITORY.id });

    screen.url.setValue('https://other.example.com/shop');
    await screen.save();
    await settle(fixture);
    expect(client.callsOf(REPOSITORY_EDIT)).toHaveLength(0);

    screen.password.setValue(PASSWORD);
    await screen.save();

    expect(client.callsOf(REPOSITORY_EDIT)).toHaveLength(1);
  });
});
