import { HttpErrorResponse } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';
import {
  KEEL_READY_PROBE,
  KEEL_WEB_SOCKET,
  KeelClient,
  KeelPipes,
  type KeelPipe,
  type PipeOptions,
} from '@globalart/keel/client';
import type { Envelope, PipeTicket } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { Subject, throwError } from 'rxjs';

const OPEN = 'desk.machine.open';
const PARAMS = { id: 'm1' };
const TICKET: PipeTicket = {
  ticket: 'ab'.repeat(32),
  path: '/api/v1/pipe',
  expiresAt: '2026-12-25T10:00:30.000Z',
};

class FakeSocket extends EventTarget {
  binaryType = 'blob';
  readonly closedWith: (number | undefined)[] = [];

  constructor(
    readonly url: string,
    readonly protocols: string[],
  ) {
    super();
  }

  close(code?: number): void {
    this.closedWith.push(code);
  }

  accept(): void {
    this.dispatchEvent(new Event('open'));
  }

  drop(code: number, reason = ''): void {
    this.dispatchEvent(new CloseEvent('close', { code, reason }));
  }
}

interface Harness {
  client: KeelMockClient;
  pipe: KeelPipe;
  dialled: FakeSocket[];
  emitted: WebSocket[];
  completed: jest.Mock;
  probe: jest.Mock<Promise<boolean>, []>;
}

function start(
  prepare: (client: KeelMockClient) => void = () => undefined,
  options?: PipeOptions,
): Harness {
  jest.useFakeTimers();
  const client = new KeelMockClient({ answers: { [OPEN]: okEnvelope(TICKET) } });
  prepare(client);
  const dialled: FakeSocket[] = [];
  const probe = jest.fn<Promise<boolean>, []>().mockResolvedValue(true);
  TestBed.configureTestingModule({
    providers: [
      { provide: KeelClient, useValue: client },
      { provide: KEEL_READY_PROBE, useValue: probe },
      {
        provide: KEEL_WEB_SOCKET,
        useValue: (url: string, protocols: string[]) => {
          const socket = new FakeSocket(url, protocols);
          dialled.push(socket);
          return socket as unknown as WebSocket;
        },
      },
    ],
  });
  const pipe = TestBed.inject(KeelPipes).open(OPEN, PARAMS, options);
  const emitted: WebSocket[] = [];
  const completed = jest.fn();
  pipe.sockets.subscribe({ next: (socket) => emitted.push(socket), complete: completed });
  return { client, pipe, dialled, emitted, completed, probe };
}

const pass = (milliseconds: number) => jest.advanceTimersByTimeAsync(milliseconds);

describe('KeelPipes', () => {
  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
    document.head.querySelector('base')?.remove();
  });

  it('dials the address of the ticket and hands out the open socket', () => {
    const base = document.createElement('base');
    base.href = 'https://keel.example/';
    document.head.append(base);
    const { client, pipe, dialled, emitted } = start();

    expect(client.callsOf(OPEN).map((call) => call.params)).toEqual([PARAMS]);
    expect(dialled[0].url).toBe('wss://keel.example/api/v1/pipe');
    expect(dialled[0].protocols).toEqual(['keel.pipe.1', TICKET.ticket]);
    expect(dialled[0].binaryType).toBe('arraybuffer');
    expect(pipe.state().phase).toBe('connecting');
    expect(emitted).toEqual([]);

    dialled[0].accept();
    const late: unknown[] = [];
    pipe.sockets.subscribe((socket) => late.push(socket));

    expect(pipe.state()).toEqual({ phase: 'open', reason: null, error: null });
    expect(emitted).toEqual([dialled[0]]);
    expect(late).toEqual([dialled[0]]);
  });

  it('asks for a new ticket once the restarted server is ready', async () => {
    const { client, pipe, dialled, emitted, probe } = start();
    dialled[0].accept();
    dialled[0].drop(1012, 'draining');

    expect(pipe.state()).toEqual({ phase: 'waiting', reason: 'draining', error: null });
    await pass(999);
    expect(probe).not.toHaveBeenCalled();
    await pass(1);
    expect(probe).toHaveBeenCalledTimes(1);
    expect(client.callsOf(OPEN)).toHaveLength(2);

    dialled[1].accept();
    expect(dialled[1].url).toBe('ws://localhost/api/v1/pipe');
    expect(emitted).toEqual([dialled[0], dialled[1]]);
  });

  it('calls nothing while the server is not ready, probing ever more rarely until retried', async () => {
    const { client, pipe, dialled, probe } = start();
    probe.mockResolvedValue(false);
    dialled[0].drop(1006);

    for (const delay of [1000, 2000, 4000, 8000, 16000, 30000, 30000]) {
      const asked = probe.mock.calls.length;
      await pass(delay - 1);
      expect(probe).toHaveBeenCalledTimes(asked);
      await pass(1);
      expect(probe).toHaveBeenCalledTimes(asked + 1);
    }
    expect(client.callsOf(OPEN)).toHaveLength(1);

    pipe.retry();
    expect(client.callsOf(OPEN)).toHaveLength(2);
    await pass(60000);
    expect(probe).toHaveBeenCalledTimes(7);
  });

  it.each([
    [1000, 'done'],
    [4001, 'expired'],
  ])('stays closed after code %i until retried', async (code, reason) => {
    const { client, pipe, dialled } = start();
    dialled[0].accept();
    dialled[0].drop(code, reason);

    expect(pipe.state()).toEqual({ phase: 'closed', reason, error: null });
    await pass(60000);
    expect(client.callsOf(OPEN)).toHaveLength(1);

    pipe.retry();
    expect(client.callsOf(OPEN)).toHaveLength(2);
    expect(dialled).toHaveLength(2);
  });

  it('closes on a refusal of the function', async () => {
    const error = { code: 'limit_exceeded', key: 'keel.error.pipe_limit' } as const;
    const { client, pipe, dialled } = start((mock) => mock.answer(OPEN, errorEnvelope(error)));

    expect(pipe.state().phase).toBe('closed');
    expect(pipe.state().error).toMatchObject(error);
    await pass(60000);
    expect(client.callsOf(OPEN)).toHaveLength(1);
    expect(dialled).toEqual([]);
  });

  it('waits out an unavailable server', async () => {
    const { pipe, dialled } = start((mock) =>
      mock.answer(OPEN, [
        errorEnvelope({ code: 'unavailable', key: 'keel.error.pipe_draining' }),
        okEnvelope(TICKET),
      ]),
    );

    expect(pipe.state()).toEqual({ phase: 'waiting', reason: null, error: null });
    await pass(1000);
    expect(dialled).toHaveLength(1);
  });

  it('waits out a call that throws', async () => {
    let call: jest.SpyInstance | undefined;
    const { pipe, dialled } = start((mock) => {
      const gateway = new HttpErrorResponse({ status: 502, error: '<html></html>' });
      call = jest.spyOn(mock, 'call').mockReturnValueOnce(throwError(() => gateway));
    });

    expect(pipe.state()).toEqual({ phase: 'waiting', reason: null, error: null });
    await pass(1000);
    expect(call).toHaveBeenCalledTimes(2);
    expect(dialled).toHaveLength(1);
  });

  it('waits out a socket that cannot be constructed', () => {
    const { pipe, dialled } = start((mock) =>
      mock.answer(OPEN, okEnvelope({ ...TICKET, path: 'http://[' })),
    );

    expect(dialled).toEqual([]);
    expect(pipe.state()).toEqual({ phase: 'waiting', reason: null, error: null });
  });

  it('gives up after three sockets in a row that never opened, until retried', async () => {
    const { client, pipe, dialled } = start();
    dialled[0].drop(1006);
    await pass(1000);
    dialled[1].accept();
    dialled[1].drop(1006);
    await pass(2000);
    dialled[2].drop(1006);
    await pass(4000);
    dialled[3].drop(1006);
    expect(pipe.state().phase).toBe('waiting');
    await pass(8000);
    dialled[4].drop(1006);

    const error = { code: 'unavailable', key: 'keel.error.pipe_unreachable' };
    expect(pipe.state()).toEqual({ phase: 'closed', reason: null, error });
    await pass(60000);
    expect(client.callsOf(OPEN)).toHaveLength(5);

    pipe.retry();
    dialled[5].drop(1006);
    expect(pipe.state().phase).toBe('waiting');
  });

  it('starts the delays over only after a connection that lasted', async () => {
    const { dialled } = start();

    dialled[0].accept();
    dialled[0].drop(1011, 'failed');
    await pass(1000);
    expect(dialled).toHaveLength(2);

    dialled[1].accept();
    dialled[1].drop(1011, 'failed');
    await pass(1999);
    expect(dialled).toHaveLength(2);
    await pass(1);
    expect(dialled).toHaveLength(3);

    dialled[2].accept();
    await pass(10000);
    dialled[2].drop(1011, 'failed');
    await pass(1000);
    expect(dialled).toHaveLength(4);
  });

  it('asks once for an unavailable function when told to connect once', async () => {
    const error = { code: 'unavailable', key: 'desk.machine.error.right' } as const;
    const { client, pipe, dialled } = start((mock) => mock.answer(OPEN, errorEnvelope(error)), {
      once: true,
    });

    expect(pipe.state().phase).toBe('closed');
    expect(pipe.state().error).toMatchObject(error);
    await pass(60000);
    expect(client.callsOf(OPEN)).toHaveLength(1);
    expect(dialled).toEqual([]);
  });

  it('asks once when the call throws and it was told to connect once', async () => {
    let call: jest.SpyInstance | undefined;
    const { pipe } = start(
      (mock) => {
        call = jest.spyOn(mock, 'call').mockReturnValue(throwError(() => new Error('offline')));
      },
      { once: true },
    );

    const error = { code: 'unavailable', key: 'keel.error.unavailable' };
    expect(pipe.state()).toEqual({ phase: 'closed', reason: null, error });
    await pass(60000);
    expect(call).toHaveBeenCalledTimes(1);
  });

  it('gives up at the first socket that never opened when told to connect once', async () => {
    const { client, pipe, dialled } = start(undefined, { once: true });

    dialled[0].drop(1006);

    const error = { code: 'unavailable', key: 'keel.error.pipe_unreachable' };
    expect(pipe.state()).toEqual({ phase: 'closed', reason: null, error });
    await pass(60000);
    expect(client.callsOf(OPEN)).toHaveLength(1);
  });

  it.each([
    [1012, 'draining', 'draining'],
    [1006, '', null],
  ])(
    'stays closed after an open socket ends with %i when told to connect once',
    async (code, sent, reason) => {
      const { client, pipe, dialled } = start(undefined, { once: true });
      dialled[0].accept();

      dialled[0].drop(code, sent);

      expect(pipe.state()).toEqual({ phase: 'closed', reason, error: null });
      await pass(60000);
      expect(client.callsOf(OPEN)).toHaveLength(1);

      pipe.retry();
      expect(client.callsOf(OPEN)).toHaveLength(2);
    },
  );

  it('opens no socket for an answer that comes after close', () => {
    const answer = new Subject<Envelope<PipeTicket>>();
    const { pipe, dialled, completed } = start((mock) => {
      jest.spyOn(mock, 'call').mockReturnValue(answer);
    });

    pipe.close();
    answer.next(okEnvelope(TICKET));

    expect(dialled).toEqual([]);
    expect(completed).toHaveBeenCalled();
  });

  it('closes the socket for good', async () => {
    const { client, pipe, dialled, completed } = start();
    dialled[0].accept();

    pipe.close();
    dialled[0].drop(1006);
    pipe.retry();
    await pass(60000);

    expect(dialled[0].closedWith).toEqual([1000]);
    expect(pipe.state()).toEqual({ phase: 'closed', reason: null, error: null });
    expect(completed).toHaveBeenCalled();
    expect(client.callsOf(OPEN)).toHaveLength(1);
  });
});
