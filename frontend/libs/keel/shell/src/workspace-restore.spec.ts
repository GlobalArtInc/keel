import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { Router, provideRouter, withComponentInputBinding } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelListComponent, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { PhxTabsService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { KeelWorkspace } from './workspace/workspace';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const BOOT = load<Boot>('boot.json');
const LIST = load<Descriptor>('descriptor-dns-zone-list.json');
const ZONES = [
  { id: 'z1', name: 'a.org', records: 3, status: 'active', dnssec: true, account: 'acme' },
];
const ROUTES = [
  { path: 'f/:func', component: KeelScreenComponent },
  { path: 'other', children: [] },
];

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

function must<T>(value: T | null | undefined, what: string): T {
  if (value === null || value === undefined) {
    throw new Error(`no ${what}`);
  }
  return value;
}

function settle(harness: RouterTestingHarness): Promise<void> {
  return new Promise((done) => setTimeout(done, 0)).then(() => {
    harness.fixture.detectChanges();
  });
}

async function start(): Promise<{ mock: KeelMockClient; harness: RouterTestingHarness }> {
  const mock = new KeelMockClient({
    boot: BOOT,
    descriptors: [LIST],
    catalogue: { lang: 'en', messages: {} },
    answers: {
      'dns.zone.list': ok({ data: ZONES, total: 60, totals: null }),
      'keel.account.options': ok({ data: [], more: false }),
    },
  });
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter(ROUTES, withComponentInputBinding()),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      { provide: KEEL_WORKSPACE, useExisting: KeelWorkspace },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  TestBed.inject(KeelWorkspace);
  const harness = await RouterTestingHarness.create();
  return { mock, harness };
}

describe('a reopened tab of the workspace', () => {
  beforeEach(() => {
    localStorage.clear();
    QuietEventSource.reset();
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    localStorage.clear();
  });

  it('a list opened again in its tab takes the search that the tab saved', async () => {
    const { mock, harness } = await start();
    const workspace = TestBed.inject(KeelWorkspace);

    await harness.navigateByUrl('/f/dns.zone.list');
    await settle(harness);
    const tab = must(TestBed.inject(PhxTabsService).activeId(), 'active tab');
    workspace.saveListState(tab, 'dns.zone.list', {
      search: 'a.org',
      sort: null,
      filters: [],
      page: 1,
    });

    await harness.navigateByUrl('/other');
    await harness.navigateByUrl('/f/dns.zone.list');
    await settle(harness);

    const list = harness.fixture.debugElement.query(By.directive(KeelListComponent))
      .componentInstance as KeelListComponent;
    expect(list.tableSearch()).toBe('a.org');
    expect(mock.callsOf('dns.zone.list').at(-1)?.params).toMatchObject({ search: 'a.org' });
  });

  it('two tabs of one list keep their own search and their number reaches no function', async () => {
    const { mock, harness } = await start();
    const workspace = TestBed.inject(KeelWorkspace);
    const list = (): KeelListComponent =>
      harness.fixture.debugElement.query(By.directive(KeelListComponent))
        .componentInstance as KeelListComponent;
    const show = async (url: string): Promise<void> => {
      await TestBed.inject(Router).navigateByUrl(url);
      await settle(harness);
      await settle(harness);
    };
    harness.fixture.autoDetectChanges(true);

    await show('/f/dns.zone.list');
    list().tableSearch.set('a.org');
    await settle(harness);
    await show('/f/dns.zone.list?_tab=2');
    expect(list().tableSearch()).toBe('');
    list().tableSearch.set('b.org');
    await settle(harness);
    await show('/f/dns.zone.list');
    expect(list().tableSearch()).toBe('a.org');
    await show('/f/dns.zone.list?_tab=2');
    expect(list().tableSearch()).toBe('b.org');

    expect(workspace.activeId()).toBe('/f/dns.zone.list?_tab=2');
    const sent = mock.callsOf('dns.zone.list').map((call) => JSON.stringify(call.params));
    expect(sent.length).toBeGreaterThan(1);
    expect(sent.filter((params) => params.includes('_tab'))).toEqual([]);
  });

  it('a workspace saved under the previous key is not restored', async () => {
    const principal = must(BOOT.principal, 'principal');
    localStorage.setItem(
      `keel.workspace.v1.${principal.id}`,
      JSON.stringify({
        v: 1,
        tabs: [
          {
            id: '/f/dns.zone.edit',
            label: 'Old',
            data: { url: '/f/dns.zone.edit', func: 'dns.zone.edit', lastActive: 1 },
          },
        ],
        active: '/f/dns.zone.edit',
        lists: {},
      }),
    );
    const { harness } = await start();

    await harness.navigateByUrl('/f/dns.zone.list');
    await settle(harness);

    const ids = TestBed.inject(PhxTabsService)
      .tabs()
      .map((tab) => tab.id);
    expect(ids).toEqual(['/f/dns.zone.list']);
  });
});
