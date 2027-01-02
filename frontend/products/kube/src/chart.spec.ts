import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelEvents, KeelI18n } from '@globalart/keel/client';
import type { Event as KeelEvent, Messages } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelAside, KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient, mergeMessages, okEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { CHART_GET, FIRST_VERSIONS, homeLink, type ChartPage } from './charts/chart';
import {
  CHART,
  CHART_FUNCTIONS,
  CHOSEN_CHART,
  DEPRECATED_CHART,
  LOCKED_CHART,
  LOCKED_REGISTRY_CHART,
  NAMESAKES_CHART,
  NOT_INSTALLED_CHART,
  NO_CLUSTER_CHART,
  PARTLY_READ_CHART,
  REFUSED_CHART,
  UNREAD_CHART,
} from './charts/chart.fixtures';
import { KubeChartPageComponent } from './charts/page.component';
import { FakeAside } from './shared/beside.fixtures';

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
  page: ChartPage,
  given: Record<string, unknown> = {},
  beside: Provider[] = [],
) {
  const client = new KeelMockClient({
    answers: { [CHART_GET]: okEnvelope(page) },
    catalogue: {
      lang: 'en',
      messages: mergeMessages(
        JSON.parse(readFileSync(EN, 'utf8')) as Messages,
        JSON.parse(readFileSync(CHART_EN, 'utf8')) as Messages,
      ),
    },
    descriptors: CHART_FUNCTIONS,
  });
  const screens = jest.fn();
  TestBed.configureTestingModule({
    imports: [KubeChartPageComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: new Subject<KeelEvent>() } },
      { provide: KeelNavigation, useValue: { leave: jest.fn(), screen: screens } },
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: { id: page.chart.id, cluster: page.cluster?.id, ...given } },
      },
      ...beside,
    ],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KubeChartPageComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const all = (selector: string) => [...element.querySelectorAll(selector)];
  return { client, screens, fixture, find, all };
}

describe('the page of a chart', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('links the home page over https only and names its host', async () => {
    const { find } = await render(CHART);

    const link = find<HTMLAnchorElement>('[data-row="home"] a');
    expect(link?.getAttribute('href')).toBe(CHART.chart.home);
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');
    expect(link?.target).toBe('_blank');
    expect(link?.textContent?.trim()).toBe('storefront.example.com');
  });

  it('shows no link for a home page that is not https', async () => {
    const { find } = await render(DEPRECATED_CHART);

    expect(find('[data-row="home"] a')).toBeNull();
    expect(find('.deprecated')).not.toBeNull();
    for (const home of ['javascript:alert(1)', 'data:text/html,x', '//example.com', 'shop']) {
      expect(homeLink(home)).toBeNull();
    }
  });

  it('shows the first versions until all are asked for', async () => {
    const { fixture, find, all } = await render(CHART);

    expect(all('tr[data-version]')).toHaveLength(FIRST_VERSIONS);
    find<HTMLButtonElement>('button.all')?.click();
    fixture.detectChanges();

    expect(all('tr[data-version]')).toHaveLength(CHART.versions.length);
  });

  it('has no card of releases and asks for no cluster where none is chosen', async () => {
    const { client, find } = await render(NO_CLUSTER_CHART);

    expect(client.callsOf(CHART_GET)[0].params).toEqual({ id: CHART.chart.id });
    expect(find('[data-section="installed"]')).toBeNull();
    expect(find('[data-section="versions"] table')).not.toBeNull();
  });

  it('asks for the namespaces chosen in the menu and says how many of them it counts', async () => {
    const { client, find } = await render(CHOSEN_CHART, { namespaces: 'shop,reports' });

    expect(client.callsOf(CHART_GET)[0].params).toEqual({
      id: CHART.chart.id,
      cluster: CHART.cluster?.id,
      namespaces: 'shop,reports',
    });
    expect(find('[data-section="installed"] .description')?.textContent).toBe(
      'Showing 2 chosen namespaces',
    );
  });

  it('stands beside its list without a cross of its own and tells the panel its name', async () => {
    const aside = new FakeAside();
    const about = jest.spyOn(aside, 'about');
    const { fixture, find } = await render(CHART, {}, [{ provide: KeelAside, useValue: aside }]);

    expect((fixture.nativeElement as HTMLElement).classList.contains('beside')).toBe(true);
    expect(find('button.leading')).toBeNull();
    expect(about).toHaveBeenLastCalledWith('storefront', 'Chart · production');
  });

  it('keeps a refusal to read the releases inside their card', async () => {
    const { find } = await render(REFUSED_CHART);

    expect(find('[data-section="installed"] .refusal')?.getAttribute('data-reason')).toBe(
      'secrets_off',
    );
    expect(find('[data-section="installed"] table')).toBeNull();
    expect(find('[data-section="versions"] table')).not.toBeNull();
    expect(find('[data-section="command"] code')?.textContent).toBe(CHART.command);
  });

  it.each([
    ['every release is read', NOT_INSTALLED_CHART, 'Not installed in this cluster', undefined],
    [
      'some namespaces are not read',
      PARTLY_READ_CHART,
      'Not installed in the namespaces Keel reads',
      undefined,
    ],
    [
      'some namespaces are chosen',
      CHOSEN_CHART,
      'Not installed in the chosen namespaces that Keel reads',
      undefined,
    ],
    ['some releases are not read', UNREAD_CHART, undefined, '12 releases are not read yet'],
    ['one release is not read', NAMESAKES_CHART, undefined, '1 release is not read yet'],
  ])('says of a chart only what is known when %s', async (_, page, absent, unread) => {
    const { find } = await render(page);

    expect(find('.absent')?.textContent?.trim()).toBe(absent);
    expect(find('.unread')?.textContent?.trim()).toBe(unread);
  });

  it.each([
    ['open', CHART, undefined],
    [
      'an index with a login',
      LOCKED_CHART,
      'This repository needs a login: first run helm repo add with --username and --password-stdin, then name the chart as repository/chart and leave --repo out',
    ],
    [
      'a registry with a login',
      LOCKED_REGISTRY_CHART,
      'This repository needs a login: run helm registry login first',
    ],
  ])('says how to log in beside the command when the repository is %s', async (_, page, told) => {
    const { find } = await render(page);

    expect(find('[data-section="command"] .login')?.textContent?.trim()).toBe(told);
  });

  it('names releases of one name with their namespaces', async () => {
    const { find } = await render(NAMESAKES_CHART);

    expect(find('.flux-note')?.textContent).toContain('reports/shop, shop/shop');
    expect(find('[data-version="4.1.0"]')?.textContent).toContain('reports/shop, shop/shop');
  });

  it('leads to the list of repositories', async () => {
    const { find, screens } = await render(CHART);

    find<HTMLButtonElement>('[data-row="repository"] button')?.click();

    expect(screens).toHaveBeenCalledWith({
      screen: 'kube.chart.repository.list',
      params: { cluster: CHART.cluster?.id },
    });
  });
});
