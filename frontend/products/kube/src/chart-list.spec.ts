import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Link } from '@globalart/keel/meta';
import { KeelAside, KeelListComponent, type ScreenTarget } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource, okEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { CHART_GET } from './charts/chart';

const FIXTURES = resolve(__dirname, '../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(resolve(FIXTURES, 'boot.json'), 'utf8')) as Boot;

const PAGE: Link = {
  screen: CHART_GET,
  params: {
    id: '$id',
    cluster: '$screen.params.cluster?',
    namespaces: '$screen.params.namespaces?',
  },
};

const CHARTS: Descriptor = {
  keel: 1,
  name: 'kube.chart.list',
  module: 'kube_chart',
  kind: 'list',
  mode: 'read',
  access: { level: 'admin' },
  params: true,
  result: true,
  ui: {
    title: 'kube.chart.list.title',
    columns: [{ key: 'name', type: 'link', primary: true, to: PAGE }],
    detail: PAGE,
  },
};

class OpenedAside extends KeelAside {
  readonly row = signal<string | null>(null);
  readonly opened: ScreenTarget[] = [];

  open(_row: string, target: ScreenTarget): Promise<boolean> {
    this.opened.push(target);
    return Promise.resolve(true);
  }

  attach(): () => void {
    return () => undefined;
  }
}

async function render(aside: OpenedAside, chosen: Record<string, unknown>): Promise<HTMLElement> {
  const answer = okEnvelope({ data: [{ id: 'c1', name: 'storefront' }], total: 1, totals: null });
  const client = new KeelMockClient({
    boot: BOOT,
    descriptors: [CHARTS],
    catalogue: { lang: 'en', messages: {} },
    answers: { [CHARTS.name]: answer },
  });
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelAside, useValue: aside },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', CHARTS);
  fixture.componentRef.setInput('params', chosen);
  for (let round = 0; round < 3; round++) {
    fixture.detectChanges();
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
  }
  fixture.detectChanges();
  return fixture.nativeElement as HTMLElement;
}

describe('the list of charts', () => {
  beforeEach(() => QuietEventSource.reset());
  afterEach(() => TestBed.resetTestingModule());

  it.each([
    ['nothing', {}],
    ['a cluster', { cluster: 'k1' }],
    ['a cluster and namespaces', { cluster: 'k1', namespaces: 'shop,reports' }],
  ])('opens a chart beside it when the menu holds %s', async (_, chosen) => {
    const aside = new OpenedAside();
    const list = await render(aside, chosen);

    expect(list.querySelector('.body .row [data-column="name"] a.link')).not.toBeNull();
    list.querySelector<HTMLElement>('.body .row')?.click();
    expect(aside.opened).toEqual([{ screen: CHART_GET, params: { id: 'c1', ...chosen } }]);
  });
});
