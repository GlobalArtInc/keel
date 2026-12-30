import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { NgZone } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router } from '@angular/router';
import { throwError } from 'rxjs';
import {
  KEEL_EVENT_SOURCE,
  KEEL_READY_PROBE,
  KeelClient,
  KeelRestart,
} from '@globalart/keel/client';
import type { Boot, Descriptor } from '@globalart/keel/meta';
import { KeelShellComponent, KeelWorkspace, keelProviders } from '@globalart/keel/shell';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';

function flush(): void {
  TestBed.inject(NgZone).run(() => TestBed.tick());
}

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT: Boot = {
  ...(JSON.parse(readFileSync(join(FIXTURES, 'boot-none.json'), 'utf8')) as Boot),
  dashboard: [],
};

const PRODUCTS = JSON.parse(
  readFileSync(join(FIXTURES, 'descriptors/keel.product.list.json'), 'utf8'),
) as Descriptor;

const MESSAGES = {
  menu: { access: 'Users and access', monitor: 'Monitoring', system: 'System' },
  keel: {
    principal: { list: { title: 'Principals' } },
    menu: { users: 'Users', logs: 'Logs', install: 'Installation' },
    shell: {
      login: { title: 'Sign in', login: 'Login', password: 'Password', submit: 'Sign in' },
      restart: {
        title: 'Keel is restarting',
        lost: 'No connection to Keel',
        text: 'This page continues by itself when Keel is back.',
        stalled: 'Keel has not answered for a minute.',
      },
    },
  },
  phx: { retry: 'Try again', loading: 'Loading' },
};

function fakeTimers(): void {
  jest.useFakeTimers({ doNotFake: ['requestAnimationFrame', 'cancelAnimationFrame'] });
}

class Server {
  up = true;

  readonly probe = async (): Promise<boolean> => this.up;
}

interface Page {
  fixture: ComponentFixture<KeelShellComponent>;
  element: HTMLElement;
  server: Server;
  client: KeelMockClient;
  restart: KeelRestart;
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

async function open(
  url: string,
  descriptors: Descriptor[] = [],
  views: string[] = [],
): Promise<Page> {
  const server = new Server();
  const client = new KeelMockClient({
    boot: { ...BOOT, views },
    descriptors,
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: {
      [PRODUCTS.name]: {
        ok: true,
        data: { data: [], total: 0, page: 1, pageSize: 25 },
        meta: { requestId: 'req-list' },
      },
    },
  });
  TestBed.configureTestingModule({
    providers: [
      ...keelProviders(),
      { provide: KeelClient, useValue: client },
      { provide: KEEL_READY_PROBE, useValue: server.probe },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (target: string, init: EventSourceInit) => new QuietEventSource(target, init),
      },
    ],
  });
  const fixture = TestBed.createComponent(KeelShellComponent);
  fixture.detectChanges();
  await TestBed.inject(Router).navigateByUrl(url);
  await settle(fixture);
  await settle(fixture);
  return {
    fixture,
    element: fixture.nativeElement,
    server,
    client,
    restart: TestBed.inject(KeelRestart),
  };
}

const modal = { shown: jest.fn(), closed: jest.fn() };

function cover(element: HTMLElement): HTMLDialogElement | null {
  const dialog = element.querySelector<HTMLDialogElement>('dialog.cover');
  return dialog?.hasAttribute('open') ? dialog : null;
}

describe('the restart cover of the shell', () => {
  beforeEach(() => {
    QuietEventSource.reset();
    modal.shown.mockClear();
    modal.closed.mockClear();
    HTMLDialogElement.prototype.showModal = function showModal(this: HTMLDialogElement) {
      modal.shown();
      this.setAttribute('open', '');
    };
    HTMLDialogElement.prototype.close = function close(this: HTMLDialogElement) {
      modal.closed();
      this.removeAttribute('open');
      this.dispatchEvent(new Event('close'));
    };
  });

  afterEach(() => {
    TestBed.resetTestingModule();
    jest.useRealTimers();
  });

  it('covers the page without destroying it, so a typed value stays, and shows the long wait with a retry after a minute', async () => {
    const { fixture, element, server, client, restart } = await open('/login');
    jest.spyOn(client, 'boot').mockReturnValue(throwError(() => new Error('unreachable')));
    const input = element.querySelector<HTMLInputElement>('phx-input input');
    expect(input).not.toBeNull();
    if (input === null) {
      return;
    }
    input.value = 'alice';
    input.dispatchEvent(new Event('input', { bubbles: true }));
    expect(cover(element)).toBeNull();

    QuietEventSource.last()?.open();
    flush();
    fakeTimers();
    server.up = false;
    TestBed.inject(NgZone).runOutsideAngular(() => restart.expect());
    QuietEventSource.last()?.drop();
    flush();
    fixture.detectChanges();
    const shown = cover(element);
    expect(shown?.querySelector('h2')?.textContent?.trim()).toBe('Keel is restarting');
    expect(shown?.querySelector('.text')?.getAttribute('aria-live')).toBe('polite');
    expect(shown?.querySelector('.text')?.textContent?.trim()).toBe(
      'This page continues by itself when Keel is back.',
    );
    expect(shown?.querySelector('button')).toBeNull();
    expect(element.querySelector('phx-input input')).toBe(input);
    expect(input.value).toBe('alice');

    await jest.advanceTimersByTimeAsync(60000);
    fixture.detectChanges();
    expect(cover(element)?.querySelector('.text')?.textContent?.trim()).toBe(
      'Keel has not answered for a minute.',
    );
    expect(cover(element)?.querySelector('button')?.textContent?.trim()).toBe('Try again');
    expect(element.querySelector('phx-input input')).toBe(input);
    expect(input.value).toBe('alice');
  });

  it('opens the cover as a modal dialog named by its heading, which Escape cannot close, and closes it on return', async () => {
    const { fixture, element, server, restart } = await open('/login');
    fakeTimers();
    TestBed.inject(NgZone).runOutsideAngular(() => restart.expect());
    fixture.detectChanges();
    const dialog = cover(element);
    expect(modal.shown).toHaveBeenCalledTimes(1);
    const labelled = dialog?.getAttribute('aria-labelledby') ?? '';
    expect(element.querySelector(`#${labelled}`)?.textContent?.trim()).toBe('Keel is restarting');
    const escape = new Event('cancel', { cancelable: true });
    dialog?.dispatchEvent(escape);
    expect(escape.defaultPrevented).toBe(true);
    dialog?.close();
    expect(modal.shown).toHaveBeenCalledTimes(2);
    expect(cover(element)).not.toBeNull();

    server.up = false;
    await jest.advanceTimersByTimeAsync(1000);
    server.up = true;
    await jest.advanceTimersByTimeAsync(1000);
    fixture.detectChanges();
    expect(cover(element)).toBeNull();
    expect(modal.closed).toHaveBeenCalledTimes(2);
  });

  it('an unexpected loss is worded as lost, and the cover goes when the server answers again', async () => {
    const { fixture, element, server, client, restart } = await open('/login');
    const boots = jest.spyOn(client, 'boot');
    QuietEventSource.last()?.open();
    flush();
    fakeTimers();
    server.up = false;
    QuietEventSource.last()?.drop();
    flush();
    await jest.advanceTimersByTimeAsync(2000);
    fixture.detectChanges();
    expect(cover(element)?.querySelector('h2')?.textContent?.trim()).toBe('No connection to Keel');
    expect(restart.visible()).toBe(true);

    server.up = true;
    await jest.advanceTimersByTimeAsync(1000);
    fixture.detectChanges();
    expect(boots).toHaveBeenCalledTimes(1);
    expect(cover(element)).toBeNull();
  });

  async function recover(page: Page): Promise<void> {
    fakeTimers();
    page.server.up = false;
    TestBed.inject(NgZone).runOutsideAngular(() => page.restart.expect());
    await jest.advanceTimersByTimeAsync(1000);
    page.server.up = true;
    await jest.advanceTimersByTimeAsync(1000);
    jest.useRealTimers();
    await settle(page.fixture);
    await settle(page.fixture);
  }

  it('a route whose function is gone after the restart leads home', async () => {
    const page = await open('/f/keel.gone.list');
    const reloads = jest.spyOn(TestBed.inject(KeelWorkspace), 'refresh');
    await recover(page);
    expect(TestBed.inject(Router).url).toBe('/f/keel.principal.list');
    expect(reloads).not.toHaveBeenCalled();
  });

  it('a route whose function stays is kept and the open list is told to reload', async () => {
    const page = await open(`/f/${PRODUCTS.name}`, [PRODUCTS]);
    const reloads = jest.spyOn(TestBed.inject(KeelWorkspace), 'refresh');
    await recover(page);
    expect(TestBed.inject(Router).url).toBe(`/f/${PRODUCTS.name}`);
    expect(reloads).toHaveBeenCalledTimes(1);
  });

  it('a route of a view is kept though a view has no function behind it', async () => {
    const page = await open('/f/keel.some.view', [], ['keel.some.view']);
    const reloads = jest.spyOn(TestBed.inject(KeelWorkspace), 'refresh');
    await recover(page);
    expect(TestBed.inject(Router).url).toBe('/f/keel.some.view');
    expect(reloads).toHaveBeenCalledTimes(1);
  });
});
