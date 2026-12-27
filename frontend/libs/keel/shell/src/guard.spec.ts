import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import { KeelClient, type Catalogue, type Fetched } from '@globalart/keel/client';
import type { Boot } from '@globalart/keel/meta';
import { KeelStartup, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient } from '@globalart/keel/testing';
import { Subject, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot-none.json'), 'utf8')) as Boot;
const CATALOGUE: Fetched<Catalogue> = { body: { lang: 'en', messages: {} }, etag: null };

class HeldClient extends KeelMockClient {
  readonly boots: Subject<Fetched<Boot> | null>[] = [];
  readonly catalogues: Subject<Fetched<Catalogue> | null>[] = [];

  override boot(): Observable<Fetched<Boot> | null> {
    const answer = new Subject<Fetched<Boot> | null>();
    this.boots.push(answer);
    return answer;
  }

  override catalogue(): Observable<Fetched<Catalogue> | null> {
    const answer = new Subject<Fetched<Catalogue> | null>();
    this.catalogues.push(answer);
    return answer;
  }
}

function configure(): { client: HeldClient; startup: KeelStartup } {
  const client = new HeldClient();
  TestBed.configureTestingModule({
    providers: [...keelProviders(), { provide: KeelClient, useValue: client }],
  });
  return { client, startup: TestBed.inject(KeelStartup) };
}

function turn(): Promise<void> {
  return new Promise((done) => setTimeout(done, 0));
}

describe('KeelStartup', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('an attempt that was not dropped and fails leaves the startup failed', async () => {
    const { client, startup } = configure();
    const attempt = startup.ready();
    client.boots[0].error(new Error('connection refused'));
    await expect(attempt).rejects.toThrow('connection refused');
    expect(startup.state()).toBe('failed');
    expect(startup.failure()).toEqual(new Error('connection refused'));
  });

  it('an attempt dropped by a reset fails without touching the next one', async () => {
    const { client, startup } = configure();
    const dropped = startup.ready();
    startup.reset();
    const next = startup.ready();
    client.boots[0].error(new Error('session ended'));
    await expect(dropped).rejects.toThrow('session ended');
    expect(startup.state()).toBe('loading');
    const joined = startup.ready();
    expect(client.boots).toHaveLength(2);

    client.boots[1].next({ body: BOOT, etag: null });
    await turn();
    client.catalogues.forEach((answer) => answer.next(CATALOGUE));
    await expect(next).resolves.toEqual(BOOT);
    await expect(joined).resolves.toEqual(BOOT);
    expect(startup.state()).toBe('ready');
  });

  it('a catalogue that answers a dropped attempt does not spare the next one its own', async () => {
    const { client, startup } = configure();
    const dropped = startup.ready();
    client.boots[0].next({ body: BOOT, etag: null });
    await turn();
    startup.reset();
    client.catalogues[0].next(CATALOGUE);
    await dropped;

    const next = startup.ready();
    client.boots[1].next({ body: BOOT, etag: null });
    await turn();
    expect(client.catalogues).toHaveLength(2);
    client.catalogues[1].next(CATALOGUE);
    await expect(next).resolves.toEqual(BOOT);
  });
});
