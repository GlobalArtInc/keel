import { TestBed } from '@angular/core/testing';
import { KEEL_READY_PROBE, KEEL_WEB_SOCKET, KeelClient, KeelPipes } from '@globalart/keel/client';
import type { Envelope, PipeTicket } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { KeelPipeDuplex, type KeelTerminalSize } from './pipe-duplex';

const OPEN = 'desk.machine.open';
const TICKET: PipeTicket = {
  ticket: 'ab'.repeat(32),
  path: '/api/v1/pipe',
  expiresAt: '2026-12-25T10:00:30.000Z',
};

class FakeSocket extends EventTarget {
  binaryType = 'blob';
  readonly sent: number[][] = [];
  readonly closedWith: (number | undefined)[] = [];

  send(frame: Uint8Array): void {
    this.sent.push(Array.from(frame));
  }

  close(code?: number): void {
    this.closedWith.push(code);
  }

  accept(): void {
    this.dispatchEvent(new Event('open'));
  }

  say(bytes: number[]): void {
    this.dispatchEvent(new MessageEvent('message', { data: new Uint8Array(bytes).buffer }));
  }

  drop(code: number, reason = ''): void {
    this.dispatchEvent(new CloseEvent('close', { code, reason }));
  }
}

function start(answer: Envelope = okEnvelope(TICKET)) {
  const client = new KeelMockClient({ answers: { [OPEN]: answer } });
  const dialled: FakeSocket[] = [];
  TestBed.configureTestingModule({
    providers: [
      { provide: KeelClient, useValue: client },
      { provide: KEEL_READY_PROBE, useValue: () => Promise.resolve(true) },
      {
        provide: KEEL_WEB_SOCKET,
        useValue: () => {
          const socket = new FakeSocket();
          dialled.push(socket);
          return socket as unknown as WebSocket;
        },
      },
    ],
  });
  const pipes = TestBed.inject(KeelPipes);
  const duplex = new KeelPipeDuplex((size: KeelTerminalSize) =>
    pipes.open(OPEN, size, { once: true }),
  );
  const heard: number[][] = [];
  duplex.output.subscribe((bytes) => heard.push(Array.from(bytes)));
  return { client, dialled, duplex, heard };
}

describe('KeelPipeDuplex', () => {
  afterEach(() => jest.useRealTimers());

  it('frames typed bytes with their length and hands out what the socket says', () => {
    const { dialled, duplex, heard } = start();
    dialled[0].accept();

    duplex.input(new Uint8Array([108, 115, 13]));
    dialled[0].say([36, 32]);

    expect(dialled[0].sent).toEqual([[0, 0, 3, 108, 115, 13]]);
    expect(heard).toEqual([[36, 32]]);
  });

  it('cuts a long paste into frames that each fit one message', () => {
    const { dialled, duplex } = start();
    dialled[0].accept();
    const pasted = Uint8Array.from({ length: 70000 }, (_, index) => index % 251);

    duplex.input(pasted);

    const frames = dialled[0].sent;
    expect(frames.length).toBeGreaterThan(1);
    for (const frame of frames) {
      expect(frame.length).toBeLessThanOrEqual(64 * 1024);
      expect((frame[1] << 8) + frame[2]).toBe(frame.length - 3);
    }
    expect(frames.flatMap((frame) => frame.slice(3))).toEqual(Array.from(pasted));
  });

  it('keeps the size within 1..500 and says it again on every new connection', () => {
    const { dialled, duplex } = start();

    duplex.resize(0, 9000);
    dialled[0].accept();
    dialled[0].drop(1006);
    duplex.retry();
    dialled[1].accept();

    const size = [1, 0, 1, 1, 244];
    expect(dialled[0].sent).toEqual([size]);
    expect(dialled[1].sent).toEqual([size]);
  });

  it('tells an end by the far side from a close of its own', () => {
    const { dialled, duplex } = start();
    dialled[0].accept();

    dialled[0].drop(1012, 'draining');

    expect(duplex.state()).toBe('closed');
    expect(duplex.ended()).toBe(true);
    expect(duplex.reason()).toBe('draining');

    duplex.retry();
    dialled[1].accept();
    expect(duplex.ended()).toBe(false);
    duplex.close();

    expect(duplex.state()).toBe('closed');
    expect(duplex.ended()).toBe(false);
  });

  it.each([
    [4001, 'expired', 'expired'],
    [1006, '', 'lost'],
    [1000, 'done', null],
  ])('names the end of a stream closed with %i', (code, reason, ending) => {
    const { dialled, duplex } = start();
    dialled[0].accept();

    dialled[0].drop(code, reason);

    expect(duplex.ending()).toBe(ending);
  });

  it('follows the pipe from connecting to closed and opens a new one with the last size', () => {
    const { client, dialled, duplex, heard } = start();
    expect(duplex.state()).toBe('connecting');
    dialled[0].accept();
    expect(duplex.state()).toBe('open');
    duplex.resize(120, 40);

    duplex.close();

    expect(duplex.state()).toBe('closed');
    expect(dialled[0].closedWith).toEqual([1000]);
    duplex.input(new Uint8Array([97]));
    expect(dialled[0].sent).toHaveLength(1);

    duplex.retry();
    dialled[1].accept();
    dialled[1].say([35]);

    expect(client.callsOf(OPEN)[1].params).toEqual({ columns: 120, rows: 40 });
    expect(duplex.state()).toBe('open');
    expect(dialled[1].sent).toEqual([[1, 0, 120, 0, 40]]);
    expect(heard).toEqual([[35]]);
  });

  it('tells why the function refused to open a stream', () => {
    const error = { code: 'limit_exceeded', key: 'keel.error.pipe_limit' } as const;
    const { dialled, duplex } = start(errorEnvelope(error));

    expect(duplex.state()).toBe('closed');
    expect(duplex.opened()).toBe(false);
    expect(duplex.error()).toMatchObject(error);
    expect(dialled).toEqual([]);
  });
});
