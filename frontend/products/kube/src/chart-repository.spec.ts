import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Envelope, Messages } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient, errorEnvelope, mergeMessages, okEnvelope } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import {
  CHART_FLUX,
  REPOSITORY_CREATE,
  REPOSITORY_EDIT,
  REPOSITORY_GET,
  type FluxRepositories,
} from './charts/repository';
import { KubeChartRepositoryComponent } from './charts/repository.component';
import {
  FLUX_CLUSTER,
  FLUX_REPOSITORIES,
  NO_FLUX,
  STORED_REPOSITORY,
} from './charts/repository.fixtures';

const PASSWORD = 'example-password';
const EN = resolve(__dirname, '../../../../products/kube/crates/kube-clusters/i18n/en.json');
const CHART_EN = resolve(
  __dirname,
  '../../../../products/kube/crates/kube-chart-store/i18n/en.json',
);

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
      [REPOSITORY_GET]: okEnvelope(STORED_REPOSITORY),
      [REPOSITORY_CREATE]: okEnvelope({ id: STORED_REPOSITORY.id }),
      [REPOSITORY_EDIT]: okEnvelope({ id: STORED_REPOSITORY.id }),
      ...answers,
    },
    catalogue: {
      lang: 'en',
      messages: mergeMessages(
        JSON.parse(readFileSync(EN, 'utf8')) as Messages,
        JSON.parse(readFileSync(CHART_EN, 'utf8')) as Messages,
      ),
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
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KubeChartRepositoryComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const all = (selector: string) => [...element.querySelectorAll(selector)];
  const screen = fixture.componentInstance;
  return { fixture, find, all, client, leave, screen };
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

    find<HTMLButtonElement>('[data-flux="HelmRepository monitoring/metrics"] button.take')?.click();
    await settle(fixture);
    expect([screen.kind.value, screen.name.value, screen.url.value]).toEqual([
      'index',
      'metrics',
      'https://metrics.example.com/charts',
    ]);
    expect([screen.login.value, screen.password.value]).toEqual(['', '']);

    find<HTMLButtonElement>('[data-flux="OCIRepository shop/shop"] button.take')?.click();
    await settle(fixture);

    expect([screen.kind.value, screen.url.value]).toEqual([
      'oci',
      'oci://registry.example.com/charts/',
    ]);
    const added = find('[data-flux="HelmRepository flux-system/platform"]');
    expect(added).not.toBeNull();
    expect(added?.querySelector('button')).toBeNull();
    expect(screen.unsaved()).toBe(true);
    expect(client.callsOf(REPOSITORY_CREATE)).toHaveLength(0);
  });

  it.each([
    ['nothing is found', NO_FLUX],
    ['there is no Flux', { ...NO_FLUX, refusal: { reason: 'absent', title: 'No', text: 'No' } }],
  ] satisfies [string, FluxRepositories][])('shows no block of Flux when %s', async (_, flux) => {
    const { find } = await render({ cluster: FLUX_CLUSTER }, {}, flux);

    expect(find('keel-kube-chart-flux')?.textContent?.trim()).toBe('');
  });

  it('tells sources of one name apart by the kind of their object', async () => {
    const [platform] = FLUX_REPOSITORIES.items;
    const { all } = await render(
      { cluster: FLUX_CLUSTER },
      {},
      {
        ...FLUX_REPOSITORIES,
        total: 2,
        items: ['HelmRepository', 'OCIRepository'].map((object) => ({
          ...platform,
          object,
          kind: 'oci' as const,
        })),
      },
    );

    const places = ['HelmRepository flux-system/platform', 'OCIRepository flux-system/platform'];
    expect(all('[data-flux]').map((row) => row.getAttribute('data-flux'))).toEqual(places);
    expect(all('button.take').map((button) => button.getAttribute('aria-label'))).toEqual(
      places.map((place) => `Add a chart from it: ${place}`),
    );
  });

  it('names the cluster of the answer and says when not every source is shown', async () => {
    const { find, client } = await render({ cluster: FLUX_CLUSTER });

    expect(find('keel-kube-chart-flux h2')?.textContent).toBe('Used by Flux in production');
    expect(find('keel-kube-chart-flux .cut')).toBeNull();
    expect(client.callsOf('kube.cluster.get')).toHaveLength(0);
  });

  it.each([
    [false, 'Shown: 3 of 1,200'],
    [true, 'Shown: 3 of 1,200+'],
  ])('counts the sources left out, more: %s', async (more, expected) => {
    const flux = { ...FLUX_REPOSITORIES, total: 1200, more };
    const { find } = await render({ cluster: FLUX_CLUSTER }, {}, flux);

    expect(find('keel-kube-chart-flux .cut')?.textContent).toBe(expected);
  });

  it('tells a refusal of Flux in one line', async () => {
    const { find } = await render(
      { cluster: FLUX_CLUSTER },
      {},
      { ...NO_FLUX, refusal: { reason: 'outside', title: 'Closed', text: 'Not allowed' } },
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
