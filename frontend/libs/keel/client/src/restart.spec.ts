import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import {
  EXPECT_WINDOW_MS,
  KEEL_EVENT_SOURCE,
  KEEL_READY_PROBE,
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelEvents,
  KeelRestart,
  LOSS_DELAY_MS,
  STALL_MS,
  announcesRestart,
  provideKeelClient,
} from '@globalart/keel/client';
import type { Boot } from '@globalart/keel/meta';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { throwError } from 'rxjs';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

class Server {
  up = true;
  asked = 0;

  readonly probe = async (): Promise<boolean> => {
    this.asked += 1;
    return this.up;
  };
}

interface Harness {
  client: KeelMockClient;
  server: Server;
  restart: KeelRestart;
  refetched: jest.SpyInstance;
  recovered: number[];
}

async function start(): Promise<Harness> {
  jest.useFakeTimers();
  const server = new Server();
  const client = new KeelMockClient({ boot: BOOT });
  TestBed.configureTestingModule({
    providers: [
      provideKeelClient(),
      providePhoenixIcons(),
      { provide: KeelClient, useValue: client },
      { provide: KEEL_READY_PROBE, useValue: server.probe },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  const restart = TestBed.inject(KeelRestart);
  const recovered: number[] = [];
  restart.recovered$.subscribe(() => recovered.push(recovered.length));
  await TestBed.inject(KeelBoot).load();
  TestBed.inject(KeelEvents).subscribe();
  TestBed.tick();
  QuietEventSource.last()?.open();
  TestBed.tick();
  const refetched = jest.spyOn(TestBed.inject(KeelBoot), 'refresh');
  return { client, server, restart, refetched, recovered };
}

async function advance(ms: number): Promise<void> {
  await jest.advanceTimersByTimeAsync(ms);
  TestBed.tick();
}

function silence(client: KeelMockClient): jest.SpyInstance {
  return jest.spyOn(client, 'boot').mockReturnValue(throwError(() => new Error('unreachable')));
}

function dropStream(): void {
  QuietEventSource.last()?.drop();
  TestBed.tick();
}

describe('KeelRestart', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.useRealTimers();
  });

  it('an announced restart covers the page, probes the server every second and refetches the boot once it answers again', async () => {
    const { server, restart, refetched, recovered } = await start();
    restart.expect();
    expect(restart.visible()).toBe(true);
    expect(restart.expected()).toBe(true);

    await advance(1000);
    expect(server.asked).toBe(2);
    expect(restart.visible()).toBe(true);
    expect(refetched).not.toHaveBeenCalled();

    server.up = false;
    await advance(3000);
    expect(server.asked).toBe(5);
    expect(restart.visible()).toBe(true);
    expect(refetched).not.toHaveBeenCalled();

    server.up = true;
    await advance(1000);
    expect(refetched).toHaveBeenCalledTimes(1);
    expect(recovered).toEqual([0]);
    expect(restart.visible()).toBe(false);
    await advance(3000);
    expect(server.asked).toBe(6);
  });

  it('a screen that holds the cover keeps it off the page until it lets go, once', async () => {
    const { restart } = await start();
    const first = restart.hold();
    const second = restart.hold();
    restart.expect();
    expect(restart.visible()).toBe(false);

    first();
    first();
    expect(restart.visible()).toBe(false);
    second();
    expect(restart.visible()).toBe(true);
  });

  it('an announced restart that never shows in the probe or the stream ends the waiting after a minute', async () => {
    const { restart, refetched } = await start();
    restart.expect();
    await advance(EXPECT_WINDOW_MS - 1000);
    expect(restart.visible()).toBe(true);
    await advance(1000);
    expect(restart.visible()).toBe(false);
    expect(refetched).not.toHaveBeenCalled();
  });

  it('a stream that closes while the readiness probe answers never shows the cover', async () => {
    const { server, restart, refetched } = await start();
    dropStream();
    for (let step = 0; step < 10; step += 1) {
      await advance(500);
      expect(restart.visible()).toBe(false);
    }
    expect(server.asked).toBe(1);
    expect(refetched).not.toHaveBeenCalled();
  });

  it('a lost server shows the cover only after the delay and takes it away when the probe answers again', async () => {
    const { server, restart, refetched } = await start();
    server.up = false;
    dropStream();
    await advance(LOSS_DELAY_MS - 100);
    expect(restart.visible()).toBe(false);
    await advance(100);
    expect(restart.visible()).toBe(true);
    expect(restart.expected()).toBe(false);

    server.up = true;
    await advance(1000);
    expect(refetched).toHaveBeenCalledTimes(1);
    expect(restart.visible()).toBe(false);
  });

  it('a stream that opens again after it closed ends the waiting even when the probe keeps failing', async () => {
    const { server, restart, refetched } = await start();
    server.up = false;
    restart.expect();
    dropStream();
    await advance(1000);
    expect(restart.visible()).toBe(true);

    QuietEventSource.last()?.open();
    TestBed.tick();
    await advance(0);
    expect(refetched).toHaveBeenCalledTimes(1);
    expect(restart.visible()).toBe(false);
  });

  it('after a minute without an answer the cover turns to the long wait, and a retry probes at once', async () => {
    const { client, server, restart, recovered } = await start();
    const silent = silence(client);
    server.up = false;
    restart.expect();
    dropStream();
    await advance(STALL_MS - 1000);
    expect(restart.stalled()).toBe(false);
    await advance(1000);
    expect(restart.stalled()).toBe(true);
    expect(restart.visible()).toBe(true);

    silent.mockRestore();
    server.up = true;
    restart.retry();
    await advance(0);
    expect(recovered).toEqual([0]);
    expect(restart.visible()).toBe(false);
    expect(restart.stalled()).toBe(false);
  });

  it('a probe that keeps failing while the stream lives ends an announced restart within the window', async () => {
    const { server, restart, refetched } = await start();
    server.up = false;
    restart.expect();
    await advance(EXPECT_WINDOW_MS - 1000);
    expect(restart.visible()).toBe(true);
    expect(restart.stalled()).toBe(false);
    await advance(1000);
    expect(restart.visible()).toBe(false);
    expect(refetched).not.toHaveBeenCalled();
  });

  it('once the wait is stalled a boot that answers ends it although the probe still fails', async () => {
    const { client, server, restart, refetched, recovered } = await start();
    server.up = false;
    restart.expect();
    dropStream();
    await advance(STALL_MS - 1000);
    expect(refetched).not.toHaveBeenCalled();
    const silent = silence(client);
    await advance(1000);
    expect(restart.stalled()).toBe(true);
    expect(recovered).toEqual([]);
    silent.mockRestore();
    await advance(1000);
    expect(recovered).toEqual([0]);
    expect(restart.visible()).toBe(false);
  });

  it('a retry tries the boot at once, and an error envelope of the server counts as an answer', async () => {
    const { client, server, restart, recovered } = await start();
    server.up = false;
    restart.expect();
    dropStream();
    await advance(1000);
    jest
      .spyOn(client, 'boot')
      .mockReturnValue(
        throwError(() => new KeelCallError({ code: 'unavailable', key: 'keel.error.unavailable' })),
      );
    restart.retry();
    await advance(0);
    expect(recovered).toEqual([0]);
    expect(restart.visible()).toBe(false);
  });

  it('signing out or an expired session ends the wait', async () => {
    const { client, restart } = await start();
    restart.expect();
    TestBed.inject(KeelBoot).drop();
    TestBed.tick();
    expect(restart.visible()).toBe(false);

    restart.expect();
    expect(restart.visible()).toBe(true);
    client.expire();
    expect(restart.visible()).toBe(false);
  });

  it('an error toast is dropped while the cover is shown and other toasts stay', async () => {
    const { restart } = await start();
    const toasts = TestBed.inject(PhxToastService);
    toasts.danger('before');
    expect(toasts.toasts().map((toast) => toast.text)).toEqual(['before']);
    toasts.closeAll();

    restart.expect();
    toasts.danger('during');
    toasts.success('kept');
    expect(toasts.toasts().map((toast) => toast.text)).toEqual(['kept']);
  });

  it('only an object with restart true announces a restart', () => {
    expect(announcesRestart({ id: 'dns', restart: true })).toBe(true);
    expect(announcesRestart({ restart: 'true' })).toBe(false);
    expect(announcesRestart({ restart: false })).toBe(false);
    expect(announcesRestart(null)).toBe(false);
    expect(announcesRestart(true)).toBe(false);
  });
});
