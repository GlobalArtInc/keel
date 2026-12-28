import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { KeelNavigation } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import {
  KEYS,
  NODE_GET,
  POLL_MS,
  SERVER_APPROVE,
  SERVER_CREATE,
  SERVER_INVITE,
  SERVER_REJECT,
} from './server-connect/connect';
import { ContainersServerConnectComponent } from './server-connect/connect.component';
import {
  ANSWERED_CARD,
  INVITATION,
  LAPSED_CARD,
  SERVER_FINGERPRINT,
  SERVER_FINGERPRINT_SHOWN,
  WAITING_CARD,
} from './server-connect/connect.fixtures';

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-containers' } };
}

function failed(error: CallError): Envelope {
  return { ok: false, error };
}

async function render(answers: Record<string, Envelope | Envelope[]> = {}) {
  const client = new KeelMockClient({
    answers: {
      [SERVER_CREATE]: ok(INVITATION),
      [NODE_GET]: ok(WAITING_CARD),
      ...answers,
    },
  });
  const leave = jest.fn();
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelNavigation, useValue: { leave } },
    ],
  });
  const success = jest.spyOn(TestBed.inject(PhxToastService), 'success');
  const fixture = TestBed.createComponent(ContainersServerConnectComponent);
  const element: HTMLElement = fixture.nativeElement;
  const pass = async (milliseconds = 0) => {
    fixture.detectChanges();
    await jest.advanceTimersByTimeAsync(milliseconds);
    fixture.detectChanges();
  };
  const click = async (selector: string) => {
    element.querySelector<HTMLElement>(selector)?.click();
    await pass();
  };
  const invite = async () => {
    fixture.componentInstance.name.setValue('build-1');
    await pass();
    await click('.create');
  };
  const text = (selector: string) => element.querySelector(selector)?.textContent?.trim() ?? null;
  const sent = (func: string) => client.callsOf(func).map((call) => call.params);
  await pass();
  return { element, fixture, leave, success, pass, click, invite, text, sent };
}

describe('the screen that connects a server', () => {
  beforeEach(() => jest.useFakeTimers());

  afterEach(() => {
    jest.useRealTimers();
    TestBed.resetTestingModule();
  });

  it('shows why a name was refused at the field', async () => {
    const { invite, text, sent } = await render({
      [SERVER_CREATE]: failed({ code: 'conflict', key: 'containers.server.error.name' }),
    });
    await invite();

    expect(text('[data-field="name"]')).toContain('containers.server.error.name');
    expect(sent(NODE_GET)).toEqual([]);
  });

  it('shows the command and the key, then asks every three seconds until the screen is gone', async () => {
    const { element, fixture, invite, pass, text, sent } = await render();
    await invite();

    expect(sent(SERVER_CREATE)).toEqual([{ name: 'build-1' }]);
    expect(text('[data-field="command"] .line')).toBe(INVITATION.command);
    expect(text('[data-field="key"] .line')).toBe(INVITATION.key);
    expect(element.querySelector<HTMLInputElement>('[data-field="name"] input')?.disabled).toBe(
      true,
    );
    await pass(POLL_MS - 1);
    expect(sent(NODE_GET)).toEqual([]);
    await pass(1);
    await pass(POLL_MS);
    expect(sent(NODE_GET)).toEqual([{ id: INVITATION.node }, { id: INVITATION.node }]);

    fixture.destroy();
    await jest.advanceTimersByTimeAsync(POLL_MS * 3);
    expect(sent(NODE_GET)).toHaveLength(2);
  });

  it('shows the short fingerprint of an answer, stops asking and approves with the whole one', async () => {
    const { element, leave, success, invite, pass, click, text, sent } = await render({
      [NODE_GET]: ok(ANSWERED_CARD),
      [SERVER_APPROVE]: ok({ id: INVITATION.id }),
    });
    await invite();
    await pass(POLL_MS);

    expect(text('.fingerprint')).toBe(SERVER_FINGERPRINT_SHOWN);
    expect(text('.system')).toBe('Debian GNU/Linux 13');
    expect(element.textContent).not.toContain(INVITATION.key);
    await pass(POLL_MS * 2);
    expect(sent(NODE_GET)).toHaveLength(1);

    await click('.approve');
    expect(sent(SERVER_APPROVE)).toEqual([{ id: INVITATION.id, fingerprint: SERVER_FINGERPRINT }]);
    expect(success).toHaveBeenCalledWith(KEYS.connected);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it('after a rejection that removed the server invites it again under its name', async () => {
    const { invite, pass, click, text, sent } = await render({
      [NODE_GET]: ok(ANSWERED_CARD),
      [SERVER_REJECT]: ok({ id: INVITATION.id, removed: true }),
    });
    await invite();
    await pass(POLL_MS);
    await click('.reject');

    expect(sent(SERVER_REJECT)).toEqual([{ id: INVITATION.id }]);
    expect(text('.rejected')).toContain(KEYS.rejectedRemoved);
    await click('.reissue');
    expect(sent(SERVER_CREATE)).toEqual([{ name: 'build-1' }, { name: 'build-1' }]);
    expect(text('[data-field="key"] .line')).toBe(INVITATION.key);
  });

  it('stops asking once the key ran out and issues a new one for the same server', async () => {
    const { element, invite, pass, click, sent } = await render({
      [NODE_GET]: [ok(LAPSED_CARD), ok(WAITING_CARD)],
      [SERVER_INVITE]: ok(INVITATION),
    });
    await invite();
    await pass(POLL_MS);
    await pass(POLL_MS * 2);

    expect(element.querySelector('.expired')).not.toBeNull();
    expect(element.textContent).not.toContain(INVITATION.key);
    expect(sent(NODE_GET)).toHaveLength(1);

    await click('.reissue');
    expect(sent(SERVER_INVITE)).toEqual([{ id: INVITATION.id }]);
    await pass(POLL_MS);
    expect(sent(NODE_GET)).toHaveLength(2);
  });
});
