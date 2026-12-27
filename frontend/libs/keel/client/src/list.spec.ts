import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { KeelCallError, listFetch, provideKeelClient, toListQuery } from '@globalart/keel/client';
import type { Envelope, ListQuery, Page } from '@globalart/keel/meta';
import type { PhxDataTableQuery } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const LIST_QUERY = load<ListQuery>('list-query.json');
const PAGE = load<Page>('page.json');

const TABLE_QUERY: PhxDataTableQuery = {
  page: 2,
  pageSize: 25,
  offset: 25,
  limit: 25,
  search: 'www',
  sort: { key: 'name', dir: 'asc' },
  filters: [{ key: 'type', value: ['A', 'AAAA'] }],
};

function expected(): ListQuery {
  return { ...LIST_QUERY, filters: (LIST_QUERY.filters ?? []).filter((filter) => !filter.op) };
}

describe('listFetch', () => {
  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [provideHttpClient(), provideHttpClientTesting(), provideKeelClient()],
    });
  });

  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('the adapter maps a table query onto the list query and the page back', async () => {
    const http = TestBed.inject(HttpTestingController);
    const fetch = TestBed.runInInjectionContext(() =>
      listFetch<{ id: string }>('dns.record.list', LIST_QUERY.scope),
    );
    expect(fetch.totals()).toBeNull();

    const pending = firstValueFrom(fetch(TABLE_QUERY));
    const request = http.expectOne({ method: 'POST', url: '/api/v1/call/dns.record.list' });
    expect(request.request.body).toEqual(expected());
    expect(request.request.body).not.toHaveProperty('offset');
    expect(request.request.body).not.toHaveProperty('limit');
    const envelope: Envelope<Page> = {
      ok: true,
      data: { ...PAGE, totals: { records: 12 } },
      meta: { requestId: 'req-list' },
    };
    request.flush(envelope);
    expect(await pending).toEqual({ data: PAGE.data, total: PAGE.total });
    expect(fetch.totals()).toEqual({ records: 12 });

    const again = firstValueFrom(fetch(TABLE_QUERY));
    http.expectOne('/api/v1/call/dns.record.list').flush({ ok: true, data: PAGE, meta: {} });
    expect(await again).toEqual({ data: PAGE.data, total: PAGE.total });
    expect(fetch.totals()).toBeNull();
  });

  it('the heading and the notes of the page follow each answer and fall back to none', async () => {
    const http = TestBed.inject(HttpTestingController);
    const fetch = TestBed.runInInjectionContext(() => listFetch<{ id: string }>('dns.record.list'));
    expect([fetch.heading(), fetch.notes(), fetch.total()]).toEqual([null, [], null]);

    const first = firstValueFrom(fetch(TABLE_QUERY));
    http.expectOne('/api/v1/call/dns.record.list').flush({
      ok: true,
      data: { data: [], total: 0, heading: 'DNS records: a.org', notes: ['From the primary.'] },
      meta: {},
    });
    await first;
    expect([fetch.heading(), fetch.notes(), fetch.total()]).toEqual([
      'DNS records: a.org',
      ['From the primary.'],
      0,
    ]);

    const second = firstValueFrom(fetch(TABLE_QUERY));
    http.expectOne('/api/v1/call/dns.record.list').flush({ ok: true, data: PAGE, meta: {} });
    await second;
    expect([fetch.heading(), fetch.notes(), fetch.total()]).toEqual([null, [], PAGE.total]);
  });

  it('the notice of the page follows each answer and is gone after a failed call', async () => {
    const http = TestBed.inject(HttpTestingController);
    const fetch = TestBed.runInInjectionContext(() => listFetch('dns.record.list'));
    const notice = { tone: 'info', title: 'No host yet' };
    expect(fetch.notice()).toBeNull();
    const first = firstValueFrom(fetch(TABLE_QUERY));
    http
      .expectOne('/api/v1/call/dns.record.list')
      .flush({ ok: true, data: { ...PAGE, notice }, meta: {} });
    await first;
    expect(fetch.notice()).toEqual(notice);
    const second = firstValueFrom(fetch(TABLE_QUERY));
    http.expectOne('/api/v1/call/dns.record.list').flush(load('envelope-403.json'), {
      status: 403,
      statusText: 'Forbidden',
    });
    await expect(second).rejects.toBeInstanceOf(KeelCallError);
    expect(fetch.notice()).toBeNull();
  });

  it('the columns come from the first page of a query and stay over its further pages', async () => {
    const http = TestBed.inject(HttpTestingController);
    const fetch = TestBed.runInInjectionContext(() => listFetch('dns.record.list'));
    const columnsOf = (label: string) => ({
      before: null,
      items: [{ key: 'c0', label, type: 'text', hidden: false }],
    });
    const read = async (query: Partial<PhxDataTableQuery>, columns?: unknown) => {
      const pending = firstValueFrom(fetch({ ...TABLE_QUERY, ...query }));
      http
        .expectOne('/api/v1/call/dns.record.list')
        .flush({ ok: true, data: { ...PAGE, columns }, meta: {} });
      await pending;
      return fetch.columns()?.items[0]?.label ?? null;
    };

    expect(fetch.columns()).toBeNull();
    expect(await read({ page: 1 }, columnsOf('Ready'))).toBe('Ready');
    expect(await read({ page: 2 }, columnsOf('Other'))).toBe('Ready');
    expect(await read({ page: 2, search: 'ftp' }, columnsOf('Issuer'))).toBe('Issuer');
    expect(await read({ page: 1, search: 'ftp' })).toBeNull();
    expect(await read({ page: 1 }, { before: null, items: [] })).toBeNull();
  });

  it('an empty search, sort, filters and scope are left out of the body', () => {
    const query: PhxDataTableQuery = {
      page: 1,
      pageSize: 50,
      offset: 0,
      limit: 50,
      search: '',
      sort: null,
      filters: [],
    };
    expect(toListQuery(query)).toEqual({ page: 1, pageSize: 50 });
    expect(toListQuery(query, {})).toEqual({ page: 1, pageSize: 50 });
  });

  it('an error envelope fails the fetch with the call error', async () => {
    const http = TestBed.inject(HttpTestingController);
    const fetch = TestBed.runInInjectionContext(() => listFetch('dns.record.list'));
    const pending = firstValueFrom(fetch(TABLE_QUERY));
    http.expectOne('/api/v1/call/dns.record.list').flush(load('envelope-403.json'), {
      status: 403,
      statusText: 'Forbidden',
    });
    await expect(pending).rejects.toBeInstanceOf(KeelCallError);
    await expect(pending).rejects.toMatchObject({ error: { code: 'forbidden_field' } });
  });
});
