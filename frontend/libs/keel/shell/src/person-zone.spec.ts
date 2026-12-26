import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelDates,
  type Fetched,
} from '@globalart/keel/client';
import type { Boot, BootPrincipal, Envelope } from '@globalart/keel/meta';
import { KeelShellComponent, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { PhxToastService } from '@globalart/phoenix-ui';
import { Subject, of, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT: Boot = {
  ...(JSON.parse(readFileSync(join(FIXTURES, 'boot-none.json'), 'utf8')) as Boot),
  dashboard: [],
};
const BROWSER = 'Asia/Tokyo';
const PREF_SET = 'settings.pref.set';
const DONE: Envelope = { ok: true, data: {}, meta: { requestId: 'req-zone' } };
const UNKNOWN: Envelope = {
  ok: false,
  error: { code: 'validation', key: 'settings.error.pref_tz', requestId: 'req-zone' },
};

function person(change: Partial<BootPrincipal> = {}): BootPrincipal {
  const own = BOOT.principal;
  if (!own) {
    throw new Error('the boot fixture has no principal');
  }
  return { ...own, level: 'user', tz: null, ...change };
}

class PersonClient extends KeelMockClient {
  readonly answered: Subject<Envelope>[] = [];
  principal: BootPrincipal | null = person();

  override boot(): Observable<Fetched<Boot> | null> {
    const principal = this.principal === null ? null : { ...this.principal };
    return of({ body: { ...BOOT, principal }, etag: null });
  }

  override call<T = unknown>(func: string, params?: unknown): Observable<Envelope<T>> {
    this.calls.push({ func, params, options: {} });
    const answer = new Subject<Envelope>();
    this.answered.push(answer);
    return answer as unknown as Observable<Envelope<T>>;
  }

  reply(envelope: Envelope): void {
    const waiting = this.answered.shift();
    waiting?.next(envelope);
    waiting?.complete();
  }
}

interface Page {
  client: PersonClient;
  boot: KeelBoot;
  dates: KeelDates;
  load: () => Promise<void>;
}

function browserNames(timeZone: string): void {
  const options = new Intl.DateTimeFormat().resolvedOptions();
  jest
    .spyOn(Intl.DateTimeFormat.prototype, 'resolvedOptions')
    .mockReturnValue({ ...options, timeZone });
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

function open(principal: BootPrincipal | null): Page {
  const client = new PersonClient();
  client.principal = principal;
  TestBed.configureTestingModule({
    providers: [
      ...keelProviders(),
      { provide: KeelClient, useValue: client },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  const fixture = TestBed.createComponent(KeelShellComponent);
  const boot = TestBed.inject(KeelBoot);
  return {
    client,
    boot,
    dates: TestBed.inject(KeelDates),
    load: async () => {
      await boot.load();
      fixture.detectChanges();
      await settle(fixture);
    },
  };
}

describe('the zone of a person', () => {
  beforeEach(() => browserNames(BROWSER));

  afterEach(() => {
    jest.restoreAllMocks();
    TestBed.resetTestingModule();
    QuietEventSource.reset();
  });

  it('is the one of the browser at once, is written once and is then known to the boot', async () => {
    const page = open(person());
    await page.load();
    expect(page.dates.zone()).toBe(BROWSER);
    await page.load();
    expect(page.client.calls.map((call) => [call.func, call.params])).toEqual([
      [PREF_SET, { key: 'tz', value: BROWSER }],
    ]);
    expect(page.boot.principal()?.tz).toBeNull();

    page.client.reply(DONE);
    await new Promise((done) => setTimeout(done, 0));
    expect(page.boot.principal()?.tz).toBe(BROWSER);
  });

  it('is never written over a chosen one', async () => {
    const page = open(person({ tz: 'Europe/Belgrade' }));
    await page.load();
    expect(page.dates.zone()).toBe('Europe/Belgrade');
    expect(page.client.calls).toEqual([]);
  });

  it('is not written for a guest, the owner or an entered session', async () => {
    const actor = { id: person().id, login: 'admin', level: 'admin', via: 'su' } as const;
    for (const principal of [null, person({ level: 'owner' }), person({ actor })]) {
      const page = open(principal);
      await page.load();
      expect(page.dates.zone()).toBe(BROWSER);
      expect(page.client.calls).toEqual([]);
      TestBed.resetTestingModule();
    }
  });

  it('stays UTC and unwritten when the browser names no zone', async () => {
    for (const named of ['', 'Mars/Olympus']) {
      browserNames(named);
      const page = open(person());
      await page.load();
      expect(page.dates.zone()).toBe('UTC');
      expect(page.client.calls).toEqual([]);
      TestBed.resetTestingModule();
    }
  });

  it('stays on screen without a word when the server does not know it', async () => {
    const page = open(person());
    await page.load();
    page.client.reply(UNKNOWN);
    await page.load();
    expect(page.dates.zone()).toBe(BROWSER);
    expect(page.boot.principal()?.tz).toBeNull();
    expect(page.client.calls).toHaveLength(1);
    expect(TestBed.inject(PhxToastService).toasts()).toEqual([]);
  });

  it('is written for the next account too, and a late answer does not touch it', async () => {
    const page = open(person());
    await page.load();
    page.client.principal = person({ id: '01J9Q3W6B1R8N5X2K4T7M0V9A1', login: 'alice' });
    await page.load();
    expect(page.client.calls).toHaveLength(2);
    page.client.reply(DONE);
    await new Promise((done) => setTimeout(done, 0));
    expect(page.boot.principal()?.tz).toBeNull();
  });
});
