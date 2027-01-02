import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import {
  KEEL_EVENT_SOURCE,
  KeelBoot,
  KeelClient,
  KeelEvents,
  KeelI18n,
  TASK_GET,
} from '@globalart/keel/client';
import type { Envelope, Messages } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation } from '@globalart/keel/renderer';
import {
  KeelMockClient,
  QuietEventSource,
  errorEnvelope,
  fixturesOf,
  mergeMessages,
  okEnvelope,
  readDump,
  type CannedAnswer,
} from '@globalart/keel/testing';
import { PhxModalService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import {
  APP_CATALOG,
  APP_GET,
  APP_PASSWORD,
  APP_REMOVE,
  APP_RETRY,
  CERTIFICATE_POLL_MS,
  HOSTING_CATALOG,
  KEYS,
  LIVE_POLL_MS,
  PASSWORD_GONE,
  STACK_GET,
} from './apps';
import { APP_ID, DOMAIN } from './apps.fixtures';
import { AppsShowComponent } from './show.component';
import {
  ADMIN_LOGIN,
  ADMIN_SECRET,
  APP_STACK,
  FAILED_INSTALL,
  INSTALLED,
  INSTALLING,
  KEPT_APP,
  NOT_FOUND,
  NO_CERTIFICATE,
  OPERATION,
  PASSWORD_ERASED,
  PENDING_CERTIFICATE,
  REMOVAL,
  SHOW_OFFERS,
  UNREACHABLE,
  UNREMOVED,
  WAITING,
} from './show.fixtures';
import { pollDelay, workRows } from './show';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const CRATES = resolve(__dirname, '../../../../../products');
const WORDS = [
  'panel/crates/hosting-apps/i18n/en.json',
  'containers/crates/containers-apps/i18n/en.json',
];
const KERNEL_WORDS: Messages = { keel: { error: { request: '{message} ({id})' } } };
const SECRET: Envelope = okEnvelope({ login: ADMIN_LOGIN, password: ADMIN_SECRET });

type Page = ComponentFixture<AppsShowComponent>;

async function settle(page: Page): Promise<void> {
  for (let round = 0; round < 6; round++) {
    await jest.advanceTimersByTimeAsync(0);
    page.detectChanges();
  }
}

async function later(page: Page, ms: number): Promise<void> {
  await jest.advanceTimersByTimeAsync(ms);
  await settle(page);
}

async function render(shown: CannedAnswer, answers: Record<string, CannedAnswer> = {}) {
  const fixtures = fixturesOf(readDump(DUMP, 'admin'));
  const messages = WORDS.map(
    (file) => JSON.parse(readFileSync(resolve(CRATES, file), 'utf8')) as Messages,
  ).reduce(mergeMessages, KERNEL_WORDS);
  const client = new KeelMockClient({
    ...fixtures,
    catalogue: { lang: 'en', messages },
    answers: {
      [APP_GET]: shown,
      [APP_CATALOG]: okEnvelope(SHOW_OFFERS),
      [STACK_GET]: okEnvelope(APP_STACK),
      [TASK_GET]: okEnvelope(OPERATION),
      ...answers,
    },
  });
  TestBed.configureTestingModule({
    imports: [AppsShowComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: { id: APP_ID }, client, principal: null },
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const replace = jest.spyOn(TestBed.inject(KeelNavigation), 'replace').mockResolvedValue(true);
  const page = TestBed.createComponent(AppsShowComponent);
  page.detectChanges();
  await settle(page);
  return { page, client, replace };
}

function find(selector: string): HTMLElement | null {
  return document.body.querySelector<HTMLElement>(selector);
}

function must(selector: string): HTMLElement {
  const element = find(selector);
  if (element === null) {
    throw new Error(`${selector} is not on the page`);
  }
  return element;
}

function within(page: Page, selector: string): HTMLElement | null {
  return (page.nativeElement as HTMLElement).querySelector<HTMLElement>(selector);
}

function textOf(selector: string): string {
  return must(selector).textContent?.replace(/\s+/g, ' ').trim() ?? '';
}

async function click(page: Page, selector: string): Promise<void> {
  must(selector).click();
  await settle(page);
}

async function type(page: Page, value: string): Promise<void> {
  const input = must('panel-app-remove .confirm input') as HTMLInputElement;
  input.value = value;
  input.dispatchEvent(new Event('input'));
  await settle(page);
}

async function escape(page: Page): Promise<void> {
  document.body.dispatchEvent(
    new KeyboardEvent('keydown', { key: 'Escape', keyCode: 27, bubbles: true }),
  );
  await settle(page);
}

function t(key: string, params?: Record<string, unknown>): string {
  return TestBed.inject(KeelI18n).t(key, params);
}

function clipboard(writes: Promise<void>): jest.Mock {
  const writeText = jest.fn().mockReturnValue(writes);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  return writeText;
}

describe('the page of an application', () => {
  beforeEach(() => jest.useFakeTimers());

  afterEach(() => {
    TestBed.inject(PhxModalService).closeAll();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    QuietEventSource.reset();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('polls while something goes on and rests otherwise', () => {
    expect(pollDelay(INSTALLING)).toBe(LIVE_POLL_MS);
    expect(pollDelay(PENDING_CERTIFICATE)).toBe(CERTIFICATE_POLL_MS);
    expect(pollDelay(NO_CERTIFICATE)).toBeNull();
    expect(pollDelay(INSTALLED)).toBeNull();
    expect(pollDelay(KEPT_APP)).toBeNull();
  });

  it('names the main service first and shows no use it was not told', () => {
    expect(workRows(SHOW_OFFERS[0].limits, null)).toEqual([
      { service: 'web', used: null, limit: 768 },
      { service: 'db', used: null, limit: 512 },
    ]);
  });

  it('shows the steps and the line of the running one, asks again and stops once it runs', async () => {
    const { page, client } = await render([okEnvelope(INSTALLING), okEnvelope(INSTALLED)]);
    expect(find('[data-step="check"]')?.dataset['mark']).toBe('done');
    expect(find('[data-step="download"]')?.dataset['mark']).toBe('now');
    expect(find('[data-step="certificate"]')?.dataset['mark']).toBe('wait');
    expect(textOf('[data-step="download"] .line')).toBe(OPERATION.message);
    await later(page, LIVE_POLL_MS);
    expect(client.callsOf(APP_GET)).toHaveLength(2);
    expect(find('panel-app-installed')).not.toBeNull();
    await later(page, LIVE_POLL_MS * 3);
    expect(client.callsOf(APP_GET)).toHaveLength(2);
  });

  it('does not ask from a hidden tab and catches up once it is shown', async () => {
    const { page, client } = await render(okEnvelope(INSTALLING));
    const hidden = jest.spyOn(document, 'hidden', 'get').mockReturnValue(true);
    await later(page, LIVE_POLL_MS * 3);
    expect(client.callsOf(APP_GET)).toHaveLength(1);
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event('visibilitychange'));
    await settle(page);
    expect(client.callsOf(APP_GET)).toHaveLength(2);
  });

  it('keeps what it knows while the panel cannot be reached', async () => {
    const { page, client } = await render([okEnvelope(INSTALLING), errorEnvelope(UNREACHABLE)]);
    await later(page, LIVE_POLL_MS);
    expect(find('panel-app-progress')).not.toBeNull();
    expect(find('phx-banner.stale')).toBeNull();
    await later(page, LIVE_POLL_MS);
    expect(client.callsOf(APP_GET)).toHaveLength(3);
  });

  it('reads itself again when this application changed and not for another', async () => {
    const { page, client } = await render(okEnvelope(INSTALLED));
    TestBed.inject(KeelEvents).subscribe();
    QuietEventSource.last()?.open();
    const changed = (id: string, seq: number) =>
      QuietEventSource.last()?.emit('data.invalidate', {
        id: `01J9ZX00000000000000000EV${seq}`,
        seq,
        type: 'containers.app.changed',
        at: '2026-12-29T21:14:00Z',
        instanceId: '01J9ZX00000000000000000INS',
        module: 'containers_app',
        data: { id },
      });
    changed('another', 1);
    await later(page, 1000);
    expect(client.callsOf(APP_GET)).toHaveLength(1);
    changed(APP_ID, 2);
    await later(page, 1000);
    expect(client.callsOf(APP_GET)).toHaveLength(2);
  });

  it('opens neither the site nor the sign-in and links no address without a certificate', async () => {
    await render(okEnvelope(NO_CERTIFICATE));
    for (const button of ['button.open', 'button.sign-in']) {
      expect(must(button).hasAttribute('disabled')).toBe(true);
      expect(must(button).getAttribute('title')).toBe(t(KEYS.openWaits));
    }
    expect(find('a[href^="http://"]')).toBeNull();
    expect(textOf('.certificate-notice')).toContain(NO_CERTIFICATE.certificate?.note);
    expect(textOf('phx-banner.done')).toContain(t(KEYS.doneTextWaits, { app: 'WordPress' }));
  });

  it('links the site, the sign-in and the memory once the certificate is issued', async () => {
    await render(okEnvelope(INSTALLED));
    expect(must('a.open').getAttribute('href')).toBe(`https://${DOMAIN}`);
    expect(must('a.sign-in').getAttribute('href')).toBe(`https://${DOMAIN}/wp-login.php`);
    expect(textOf('[data-service="web"] .val')).toContain('312');
    expect(textOf('[data-service="db"] .val')).toContain('188');
    expect(find('.show-password')).toBeNull();
  });

  it('asks for the password once, holds it against Esc and forgets it on closing', async () => {
    const logs = (['log', 'info', 'warn', 'error', 'debug'] as const).map((level) =>
      jest.spyOn(console, level),
    );
    const { page, client } = await render(okEnvelope(WAITING), { [APP_PASSWORD]: SECRET });
    must('.show-password').click();
    await click(page, '.show-password');
    expect(textOf('panel-app-password .secret')).toBe(ADMIN_SECRET);
    expect(client.callsOf(APP_PASSWORD)).toHaveLength(1);
    await escape(page);
    expect(find('panel-app-password')).not.toBeNull();
    await click(page, 'panel-app-password .saved');
    expect(find('panel-app-password')).toBeNull();
    expect(document.documentElement.innerHTML).not.toContain(ADMIN_SECRET);
    expect(
      JSON.stringify([{ ...localStorage }, { ...sessionStorage }, history.state]),
    ).not.toContain(ADMIN_SECRET);
    expect(JSON.stringify(logs.map((log) => log.mock.calls))).not.toContain(ADMIN_SECRET);
  });

  it('copies the password and signs in, and stays open when the copy fails', async () => {
    const { page } = await render(okEnvelope(WAITING), { [APP_PASSWORD]: SECRET });
    const tab = { opener: window } as unknown as Window;
    const open = jest.spyOn(window, 'open').mockReturnValue(tab);
    await click(page, '.show-password');
    clipboard(Promise.reject(new Error('denied')));
    await click(page, '.copy-enter');
    expect(open).not.toHaveBeenCalled();
    expect(find('panel-app-password')).not.toBeNull();
    const writeText = clipboard(Promise.resolve());
    await click(page, '.copy-enter');
    expect(writeText).toHaveBeenCalledWith(ADMIN_SECRET);
    expect(open).toHaveBeenCalledWith(`https://${DOMAIN}/wp-login.php`, '_blank');
    expect(tab.opener).toBeNull();
    expect(find('panel-app-password')).toBeNull();
  });

  it('offers only a copy before the certificate', async () => {
    const { page } = await render(okEnvelope(NO_CERTIFICATE), { [APP_PASSWORD]: SECRET });
    await click(page, '.show-password');
    expect(find('.copy-enter')).toBeNull();
    expect(find('panel-app-password .copy')).not.toBeNull();
  });

  it('repeats a lost request with the same key and never shows a masked answer as a password', async () => {
    const { page, client } = await render(okEnvelope(WAITING), {
      [APP_PASSWORD]: [
        errorEnvelope(UNREACHABLE),
        okEnvelope({ login: ADMIN_LOGIN, password: '***' }),
      ],
    });
    await click(page, '.show-password');
    await click(page, 'panel-app-password .again');
    const keys = client.callsOf(APP_PASSWORD).map((call) => call.options.idempotencyKey);
    expect(keys).toHaveLength(2);
    expect(keys[0]).toBeTruthy();
    expect(keys[1]).toBe(keys[0]);
    expect(find('panel-app-password .secret')).toBeNull();
    expect(textOf('panel-app-password .failure')).toContain(t(PASSWORD_GONE));
  });

  it('says the password is erased and reads the page again', async () => {
    const { page, client } = await render(okEnvelope(WAITING), {
      [APP_PASSWORD]: errorEnvelope(PASSWORD_ERASED),
    });
    await click(page, '.show-password');
    expect(textOf('panel-app-password .failure')).toContain(t(PASSWORD_GONE));
    expect(find('panel-app-password .again')).toBeNull();
    expect(client.callsOf(APP_GET)).toHaveLength(2);
  });

  it('keeps the data by default and lists the DNS record only among what stays', async () => {
    const { page, client } = await render(okEnvelope(INSTALLED), {
      [APP_REMOVE]: okEnvelope(REMOVAL),
    });
    await click(page, 'button.remove');
    const record = t(KEYS.removeDns, { domain: DOMAIN });
    expect(textOf('panel-app-remove .stays')).toContain(record);
    expect(textOf('panel-app-remove .goes')).not.toContain(record);
    await click(page, 'panel-app-remove .go');
    expect(client.callsOf(APP_REMOVE).map((call) => call.params)).toEqual([
      { id: APP_ID, data: false },
    ]);
    expect(find('panel-app-remove')).toBeNull();
  });

  it('removes the data only after the exact domain and then leaves for the catalog', async () => {
    const { page, client, replace } = await render(
      [okEnvelope(INSTALLED), errorEnvelope(NOT_FOUND)],
      { [APP_REMOVE]: okEnvelope(REMOVAL) },
    );
    const success = jest.spyOn(TestBed.inject(PhxToastService), 'success');
    await click(page, 'button.remove');
    await click(page, 'panel-app-remove .choice.data input');
    const record = t(KEYS.removeDns, { domain: DOMAIN });
    expect(textOf('panel-app-remove .stays')).toContain(record);
    expect(textOf('panel-app-remove .goes')).not.toContain(record);
    const field = must('panel-app-remove .confirm input');
    expect(must('panel-app-remove .confirm label').getAttribute('for')).toBe(field.id);
    await type(page, `${DOMAIN} `);
    expect(must('panel-app-remove .go').hasAttribute('disabled')).toBe(true);
    await type(page, DOMAIN);
    await click(page, 'panel-app-remove .go');
    expect(client.callsOf(APP_REMOVE).map((call) => call.params)).toEqual([
      { id: APP_ID, data: true, confirm: DOMAIN },
    ]);
    expect(replace).toHaveBeenCalledWith({ screen: HOSTING_CATALOG, params: {} });
    expect(success).toHaveBeenCalledWith(t(KEYS.removeLeft, { names: DOMAIN }), {
      title: t(KEYS.removeGone, { app: 'WordPress' }),
    });
  });

  it('brings kept data back and erases it without offering to keep it', async () => {
    const { page, client } = await render(okEnvelope(KEPT_APP), {
      [APP_RETRY]: okEnvelope({ id: APP_ID, step: 'prepare', task: { id: OPERATION.id } }),
    });
    await click(page, 'button.bring-back');
    expect(client.callsOf(APP_RETRY).map((call) => call.params)).toEqual([{ id: APP_ID }]);
    expect(client.callsOf(APP_RETRY)[0].options.idempotencyKey).toBeTruthy();
    await click(page, 'button.erase');
    expect(find('panel-app-remove phx-radio')).toBeNull();
    expect(textOf('panel-app-remove .goes')).not.toContain(t(KEYS.removeContainers));
    await escape(page);
    expect(find('panel-app-remove')).toBeNull();
  });

  it('retries a failed installation and shows the reason of the server', async () => {
    const { page, client } = await render(okEnvelope(FAILED_INSTALL), {
      [APP_RETRY]: okEnvelope({ id: APP_ID, step: 'setup', task: { id: OPERATION.id } }),
    });
    expect(textOf('phx-banner.failure')).toContain(FAILED_INSTALL.error?.text);
    expect(find('[data-step="prepare"]')?.dataset['mark']).toBe('failed');
    expect(find('button.log')).not.toBeNull();
    await click(page, 'button.retry');
    expect(client.callsOf(APP_RETRY)).toHaveLength(1);
  });

  it('removes again with the choice already made and without the steps', async () => {
    const { page } = await render(okEnvelope(UNREMOVED));
    expect(within(page, 'panel-app-progress')).toBeNull();
    await click(page, 'button.remove-again');
    expect(find('panel-app-remove phx-radio')).toBeNull();
    expect(find('panel-app-remove .confirm')).not.toBeNull();
  });
});
