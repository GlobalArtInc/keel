import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelI18n,
  SU_ENDED_KEY,
  provideKeelClient,
} from '@globalart/keel/client';
import type { Boot } from '@globalart/keel/meta';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

describe('KeelBoot', () => {
  let boot: KeelBoot;
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [provideHttpClient(), provideHttpClientTesting(), provideKeelClient()],
    });
    boot = TestBed.inject(KeelBoot);
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  it('load keeps the payload as signals, a refetch sends If-None-Match and refresh does not', async () => {
    expect(boot.loaded()).toBe(false);
    expect(boot.menu()).toEqual([]);

    const first = boot.load();
    const request = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    expect(request.request.headers.has('If-None-Match')).toBe(false);
    request.flush(BOOT, { headers: { ETag: `"${BOOT.meta}"` } });
    expect(await first).toEqual(BOOT);
    expect(boot.loaded()).toBe(true);
    expect(boot.principal()?.login).toBe('res1');
    expect(boot.products().map((product) => product.id)).toEqual(['dns', 'panel']);
    expect(boot.brand()?.name).toBe('product.panel.brand');
    expect(boot.menu().map((group) => group.id)).toEqual(['dns', 'hosting', 'access', 'system']);
    expect(boot.views()).toEqual([]);
    expect(boot.meta()).toBe(BOOT.meta);
    expect(TestBed.inject(KeelClient).metaVersion()).toBe(BOOT.meta);

    const second = boot.load();
    const refetch = http.expectOne('/api/v1/boot');
    expect(refetch.request.headers.get('If-None-Match')).toBe(`"${BOOT.meta}"`);
    refetch.flush(null, { status: 304, statusText: 'Not Modified' });
    expect(await second).toEqual(BOOT);
    expect(boot.principal()?.login).toBe('res1');

    const third = boot.load();
    const changed = { ...BOOT, meta: 'm-next', views: ['hosting.file-manager'] };
    http.expectOne('/api/v1/boot').flush(changed, { headers: { ETag: '"m-next"' } });
    expect(await third).toEqual(changed);
    expect(boot.views()).toEqual(['hosting.file-manager']);
    expect(TestBed.inject(KeelClient).metaVersion()).toBe('m-next');

    const enrolled = boot.refresh();
    const unconditional = http.expectOne('/api/v1/boot');
    expect(unconditional.request.headers.has('If-None-Match')).toBe(false);
    unconditional.flush(
      { ...changed, principal: { ...changed.principal, totp: true } },
      { headers: { ETag: '"m-next"' } },
    );
    await enrolled;
    expect(boot.principal()?.totp).toBe(true);
    expect(boot.loaded()).toBe(true);

    boot.drop();
    expect(boot.loaded()).toBe(false);
    const fourth = boot.load();
    const fresh = http.expectOne('/api/v1/boot');
    expect(fresh.request.headers.has('If-None-Match')).toBe(false);
    fresh.flush(BOOT);
    await fourth;
  });

  it('concurrent loads share one request and a changed meta version refetches a held payload alone', async () => {
    const client = TestBed.inject(KeelClient);
    client.invalidateMeta('m-early');
    http.expectNone('/api/v1/boot');

    const first = boot.load();
    const second = boot.load();
    const request = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    request.flush(BOOT, { headers: { ETag: `"${BOOT.meta}"` } });
    expect(await first).toEqual(BOOT);
    expect(await second).toEqual(BOOT);
    http.expectNone('/api/v1/boot');

    client.invalidateMeta('m-next');
    const refetch = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    expect(refetch.request.headers.get('If-None-Match')).toBe(`"${BOOT.meta}"`);
    const joined = boot.load();
    http.expectNone('/api/v1/boot');
    refetch.flush({ ...BOOT, meta: 'm-next' }, { headers: { ETag: '"m-next"' } });
    expect((await joined).meta).toBe('m-next');
    expect(boot.meta()).toBe('m-next');

    client.invalidateMeta(null);
    const early = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    client.invalidateMeta(null);
    client.invalidateMeta(null);
    http.expectNone('/api/v1/boot');
    early.flush(null, { status: 304, statusText: 'Not Modified' });
    await new Promise((done) => setTimeout(done, 0));
    http
      .expectOne({ method: 'GET', url: '/api/v1/boot' })
      .flush(null, { status: 500, statusText: 'Server Error' });
    await new Promise((done) => setTimeout(done, 0));
    expect(boot.meta()).toBe('m-next');
    expect(boot.loaded()).toBe(true);

    client.invalidateMeta('m-later');
    const abandoned = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    expect(abandoned.request.headers.get('If-None-Match')).toBe('"m-next"');
    boot.drop();
    expect(boot.loaded()).toBe(false);
    abandoned.flush({ ...BOOT, meta: 'm-later' }, { headers: { ETag: '"m-later"' } });
    await new Promise((done) => setTimeout(done, 0));
    expect(boot.loaded()).toBe(false);
    expect(boot.principal()).toBeNull();

    client.invalidateMeta('m-last');
    http.expectNone('/api/v1/boot');

    const fresh = boot.load();
    const unconditional = http.expectOne({ method: 'GET', url: '/api/v1/boot' });
    expect(unconditional.request.headers.has('If-None-Match')).toBe(false);
    unconditional.flush(null, { status: 304, statusText: 'Not Modified' });
    await expect(fresh).rejects.toBeInstanceOf(TypeError);
    expect(boot.loaded()).toBe(false);
  });

  it('a boot that ends the entered session is read again once and tells it, except while a switch is under way', async () => {
    let ends = 0;
    boot.suEnded.subscribe(() => (ends += 1));
    const own = BOOT.principal;
    if (!own) {
      throw new Error('the boot fixture has no principal');
    }
    const entered: Boot = {
      ...BOOT,
      principal: { ...own, actor: { id: own.id, login: 'admin', level: 'admin', via: 'su' } },
    };
    const refuse = (): void =>
      http
        .expectOne('/api/v1/boot')
        .flush(
          { ok: false, error: { code: 'forbidden', key: SU_ENDED_KEY } },
          { status: 403, statusText: 'Forbidden' },
        );
    const answer = async (body: Boot): Promise<void> => {
      await new Promise((done) => setTimeout(done, 0));
      http.expectOne('/api/v1/boot').flush(body);
    };

    const first = boot.load();
    refuse();
    await answer(BOOT);
    expect(await first).toEqual(BOOT);
    expect(ends).toBe(1);

    const twice = boot.refresh();
    refuse();
    await new Promise((done) => setTimeout(done, 0));
    refuse();
    await expect(twice).rejects.toBeInstanceOf(KeelCallError);
    expect(ends).toBe(1);

    for (const [after, during, told] of [
      [BOOT, false, 1],
      [BOOT, true, 0],
      [{ ...BOOT, principal: null }, false, 0],
      [entered, false, 0],
    ] as const) {
      boot.drop();
      const before = boot.load();
      await answer(entered);
      await before;
      ends = 0;
      const next = during ? boot.switching(() => boot.refresh()) : boot.refresh();
      await answer(after);
      await next;
      expect(ends).toBe(told);
    }
  });

  it('a boot of another meta version is held only with the words that came for it', async () => {
    const client = TestBed.inject(KeelClient);
    const i18n = TestBed.inject(KeelI18n);
    const turn = (): Promise<void> => new Promise((done) => setTimeout(done, 0));
    const answer = async (meta: string): Promise<void> => {
      http.expectOne('/api/v1/boot').flush({ ...BOOT, meta });
      await turn();
    };
    const words = () => http.expectOne('/api/v1/i18n?lang=en');
    const served = (title: string) => ({
      ok: true,
      data: { lang: 'en', messages: { added: title } },
      meta: { requestId: 'req-i18n' },
    });
    const spoken = i18n.load('en');
    words().flush(served('before'), { headers: { ETag: '"c-1"' } });
    await spoken;

    const first = boot.load();
    await answer('m-1');
    await first;
    const same = boot.load();
    await answer('m-1');
    await same;
    http.expectNone('/api/v1/i18n?lang=en');

    const changed = boot.load();
    await answer('m-2');
    const awaited = words();
    expect(awaited.request.headers.get('If-None-Match')).toBe('"c-1"');
    expect(boot.meta()).toBe('m-1');
    awaited.flush(served('after'), { headers: { ETag: '"c-2"' } });
    await changed;
    expect(boot.meta()).toBe('m-2');
    expect(i18n.t('added')).toBe('after');

    const overtaken = boot.load();
    await answer('m-3');
    const late = words();
    boot.drop();
    late.flush(served('late'));
    await overtaken;
    expect(boot.loaded()).toBe(false);

    const again = boot.load();
    await answer('m-3');
    await again;
    http.expectNone('/api/v1/i18n?lang=en');

    let ends = 0;
    boot.suEnded.subscribe(() => (ends += 1));
    const failing = boot.load();
    http
      .expectOne('/api/v1/boot')
      .flush(
        { ok: false, error: { code: 'forbidden', key: SU_ENDED_KEY } },
        { status: 403, statusText: 'Forbidden' },
      );
    await turn();
    await answer('m-4');
    words().flush(null, { status: 502, statusText: 'Bad Gateway' });
    await expect(failing).rejects.toMatchObject({ status: 502 });
    expect(boot.meta()).toBe('m-3');
    expect(ends).toBe(0);

    client.invalidateMeta('m-4');
    await answer('m-4');
    words().flush(served('retried'));
    await turn();
    expect(boot.meta()).toBe('m-4');
    expect(i18n.t('added')).toBe('retried');
    expect(ends).toBe(1);
  });

  it('a 401 on boot emits unauthenticated and rejects the load', async () => {
    const bursts: number[] = [];
    TestBed.inject(KeelClient).unauthenticated.subscribe(() => bursts.push(1));
    const pending = boot.load();
    http
      .expectOne('/api/v1/boot')
      .flush(
        { ok: false, error: { code: 'unauthenticated', key: 'keel.error.unauthenticated' } },
        { status: 401, statusText: 'Unauthorized' },
      );
    await expect(pending).rejects.toBeInstanceOf(KeelCallError);
    await expect(pending).rejects.toMatchObject({ error: { code: 'unauthenticated' } });
    expect(bursts).toHaveLength(1);
    expect(boot.loaded()).toBe(false);
  });
});
