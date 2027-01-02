import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { Router } from '@angular/router';
import {
  AUTH_LOGOUT,
  AUTH_SU_EXIT,
  KEEL_EVENT_SOURCE,
  KeelClient,
  KeelEvents,
  META_INVALIDATE,
  SU_ENDED_KEY,
  type Fetched,
  KeelCallError,
  UNAUTHENTICATED_KEY,
} from '@globalart/keel/client';
import type { Boot, Envelope } from '@globalart/keel/meta';
import {
  BASE_CHROMA,
  KeelShellComponent,
  KeelStartup,
  KeelSu,
  KeelTotpEnrollComponent,
  TOTP_CONFIRM,
  chromaScale,
  keelProviders,
  plainClick,
} from '@globalart/keel/shell';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import {
  PhxConfirmService,
  PhxDrawerService,
  PhxModalService,
  PhxThemeService,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { mergeMap, of, tap, throwError, timer, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT: Boot = {
  ...(JSON.parse(readFileSync(join(FIXTURES, 'boot-none.json'), 'utf8')) as Boot),
  dashboard: [],
};

const MESSAGES = {
  menu: { access: 'Users and access', monitor: 'Monitoring', system: 'System' },
  keel: {
    account: { list: { title: 'Accounts' } },
    principal: { list: { title: 'Principals' } },
    product: { list: { title: 'Products' } },
    doctor: { run: { title: 'Health' } },
    logs: { stream: { title: 'Log' } },
    menu: {
      access: 'Access',
      principals: 'Users',
      server_log: 'Server log',
      install: 'Installation',
    },
    shell: { boot_failed: 'The installation did not answer; reload the page' },
  },
  auth: { error: { su_ended: 'You are back in your own session' } },
  phx: { retry: 'Try again', loading: 'Loading' },
};

class FlakyClient extends KeelMockClient {
  down = true;

  override boot(): Observable<Fetched<Boot> | null> {
    return this.down ? throwError(() => new Error('connection refused')) : super.boot();
  }
}

class EndedSessionClient extends KeelMockClient {
  private ended = true;

  override boot(): Observable<Fetched<Boot> | null> {
    if (!this.ended) {
      return super.boot();
    }
    this.ended = false;
    return timer(0).pipe(
      mergeMap(() => {
        this.expire();
        return throwError(
          () =>
            new KeelCallError({
              code: 'unauthenticated',
              key: UNAUTHENTICATED_KEY,
              requestId: 'req-ended',
            }),
        );
      }),
    );
  }
}

const SU_ENDED_TEXT = MESSAGES.auth.error.su_ended;
const SU_ENDED: Envelope = {
  ok: false,
  error: { code: 'forbidden', key: SU_ENDED_KEY, requestId: 'req-su' },
};
const DONE: Envelope = { ok: true, data: {}, meta: { requestId: 'req-done' } };

function enteredBoot(): Boot {
  const own = BOOT.principal;
  if (!own) {
    throw new Error('the boot fixture has no principal');
  }
  return {
    ...BOOT,
    principal: {
      ...own,
      id: '01J9Q3W6B1R8N5X2K4T7M0V9A1',
      login: 'alice',
      actor: { id: own.id, login: own.login, level: own.level, via: 'su' },
    },
  };
}

class DelegatedClient extends KeelMockClient {
  current = enteredBoot();

  constructor(
    answers: Record<string, Envelope[]> = {},
    private readonly after: Boot[] = [],
  ) {
    super({ answers, catalogue: { lang: 'en', messages: MESSAGES } });
    this.changeMeta(BOOT.meta);
  }

  override boot(): Observable<Fetched<Boot> | null> {
    return of({ body: this.current, etag: null });
  }

  override call<T = unknown>(func: string, params?: unknown): Observable<Envelope<T>> {
    const answered = super.call<T>(func, params);
    this.current = this.after.shift() ?? this.current;
    return answered.pipe(
      tap((envelope) => {
        if (!envelope.ok && envelope.error.key === SU_ENDED_KEY) {
          this.invalidateMeta(null);
        }
      }),
    );
  }
}

async function delegated(client: DelegatedClient): Promise<ComponentFixture<KeelShellComponent>> {
  const fixture = configure(client);
  await TestBed.inject(Router).navigateByUrl('/f/keel.account.list');
  await settle(fixture);
  expect(fixture.nativeElement.querySelector('[data-acting-as]')).not.toBeNull();
  return fixture;
}

function toasts(): string[] {
  return TestBed.inject(PhxToastService)
    .toasts()
    .map((toast) => toast.text);
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

function configure(client: KeelMockClient): ComponentFixture<KeelShellComponent> {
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
  fixture.detectChanges();
  return fixture;
}

describe('KeelShellComponent', () => {
  beforeEach(() => QuietEventSource.reset());

  afterEach(() => TestBed.resetTestingModule());

  it('shows the loader until the boot answers, the failure with a retry when it does not, and the layout with the menu once it does', async () => {
    const client = new FlakyClient({ boot: BOOT, catalogue: { lang: 'en', messages: MESSAGES } });
    const fixture = configure(client);
    const router = TestBed.inject(Router);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-startup')).toBe('loading');
    expect(element.querySelector('phx-loader')).not.toBeNull();

    const loads = jest.spyOn(client, 'boot');
    const failed = router.navigateByUrl('/f/keel.account.list');
    await expect(failed).resolves.toBe(false);
    await settle(fixture);
    expect(loads).toHaveBeenCalledTimes(1);
    expect(QuietEventSource.opened).toHaveLength(0);
    expect(TestBed.inject(KeelEvents).state().phase).toBe('idle');
    expect(element.getAttribute('data-startup')).toBe('failed');
    expect(element.querySelector('phx-error .text')?.textContent?.trim()).toBe(
      'keel.shell.boot_failed',
    );
    expect(TestBed.inject(KeelStartup).failure()).toBeInstanceOf(Error);
    expect(element.querySelector('router-outlet')).toBeNull();
    await expect(router.navigateByUrl('/')).resolves.toBe(false);
    expect(loads).toHaveBeenCalledTimes(1);

    client.down = false;
    const retry = element.querySelector<HTMLButtonElement>('phx-error button');
    expect(retry?.textContent?.trim()).toBe('Retry');
    retry?.click();
    await settle(fixture);
    await settle(fixture);
    expect(loads).toHaveBeenCalledTimes(2);
    expect(element.getAttribute('data-startup')).toBe('ready');
    expect(router.url).toBe('/f/keel.principal.list');
    expect(TestBed.inject(KeelStartup).failure()).toBeNull();
    expect(QuietEventSource.opened).toHaveLength(1);
    expect(QuietEventSource.last()?.url).toBe('/api/v1/events');
    expect(QuietEventSource.last()?.init).toEqual({ withCredentials: true });
    expect(TestBed.inject(KeelEvents).state().phase).toBe('connecting');

    const theme = TestBed.inject(PhxThemeService);
    expect(theme.hue()).toBe(BOOT.brand.hue);
    expect(theme.chroma()).toBeCloseTo(BOOT.brand.chroma / BASE_CHROMA);
    expect(chromaScale(BASE_CHROMA)).toBe(1);

    const areas = [...element.querySelectorAll<HTMLAnchorElement>('keel-areas a[data-area]')];
    expect(areas.map((area) => area.querySelector('.label')?.textContent)).toEqual([
      'Monitoring',
      'System',
    ]);
    expect(areas.map((area) => area.getAttribute('href'))).toEqual([
      '/f/keel.doctor.run',
      '/f/keel.principal.list',
    ]);
    expect(areas.map((area) => area.getAttribute('aria-current'))).toEqual([null, 'true']);
    const branches = [...element.querySelectorAll('phx-sidebar-item.branch > .row .label')];
    expect(branches.map((label) => label.textContent)).toEqual(['Access', 'Installation']);
    const users = element.querySelector('phx-sidebar-item[data-func="keel.principal.list"] a');
    expect(users?.classList.contains('item_active')).toBe(true);
    expect(element.querySelector('phx-sidebar nav.menu')?.getAttribute('aria-label')).toBe(
      'System',
    );

    const click = new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 });
    areas[0]?.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    await settle(fixture);
    expect(router.url).toBe('/f/keel.doctor.run');

    const items = [...element.querySelectorAll('keel-layout phx-sidebar-item')];
    expect(items.map((item) => item.querySelector('.label')?.textContent)).toEqual([
      'Health',
      'Server log',
    ]);
    expect(items.map((item) => item.querySelector('a')?.getAttribute('href'))).toEqual([
      '/f/keel.doctor.run',
      '/f/keel.logs.stream',
    ]);

    items[1]?.querySelector<HTMLAnchorElement>('a')?.click();
    await settle(fixture);
    expect(router.url).toBe('/f/keel.logs.stream');
    expect(items[1]?.querySelector('a')?.classList.contains('item_active')).toBe(true);

    const withKey = new MouseEvent('click', { bubbles: true, cancelable: true, metaKey: true });
    items[0]?.dispatchEvent(withKey);
    expect(withKey.defaultPrevented).toBe(false);
    await settle(fixture);
    expect(router.url).toBe('/f/keel.logs.stream');
    expect(plainClick(withKey)).toBe(false);
    expect(plainClick(new MouseEvent('click', { button: 1 }))).toBe(false);
    expect(plainClick(new MouseEvent('click', { button: 0 }))).toBe(true);
  });

  it('a page opened after the session ended shows the sign-in form that leads back to it', async () => {
    const client = new EndedSessionClient({
      boot: { ...BOOT, principal: null },
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const fixture = configure(client);
    await TestBed.inject(Router).navigateByUrl('/f/auth.totp.enroll');
    await settle(fixture);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/login?returnTo=%2Ff%2Fauth.totp.enroll');
    expect(fixture.nativeElement.querySelector('keel-login')).not.toBeNull();
    expect(TestBed.inject(KeelStartup).state()).toBe('ready');
  });

  it('the end of an entered session is told once as an error toast and leaves the page of the other principal', async () => {
    for (const shown of [false, true]) {
      const client = new DelegatedClient();
      const fixture = await delegated(client);
      if (shown) {
        TestBed.inject(PhxToastService).danger(`${SU_ENDED_TEXT} (request req-su)`);
      }
      const confirmed = TestBed.inject(PhxConfirmService).confirm('Delete it?');
      client.current = BOOT;
      QuietEventSource.last()?.emit(META_INVALIDATE, { meta: null });
      await settle(fixture);
      await settle(fixture);
      expect(fixture.nativeElement.querySelector('[data-acting-as]')).toBeNull();
      expect(TestBed.inject(Router).url).toBe('/f/keel.principal.list');
      expect(await confirmed).toBe(false);
      expect(toasts()).toHaveLength(1);
      expect(toasts()[0]).toContain(SU_ENDED_TEXT);
      expect(TestBed.inject(PhxToastService).toasts()[0].status).toBe('danger');
      TestBed.inject(PhxToastService).closeAll();
      TestBed.resetTestingModule();
    }
  });

  it('the end of the session closes the dialogs left open and leads to the sign-in form', async () => {
    const client = new DelegatedClient();
    const fixture = await delegated(client);
    const closed = [
      jest.spyOn(TestBed.inject(PhxConfirmService), 'closeAll'),
      jest.spyOn(TestBed.inject(PhxDrawerService), 'closeAll'),
    ];
    const enroll = TestBed.inject(PhxModalService).open(KeelTotpEnrollComponent, {
      data: { secret: 'JBSWY3DPEHPK3PXP', uri: 'otpauth://totp/keel:res1' },
    });
    const confirmed = TestBed.inject(PhxConfirmService).confirm('Delete it?');
    client.current = { ...BOOT, principal: null };
    client.expire();
    await settle(fixture);
    await settle(fixture);
    for (const closing of closed) {
      expect(closing).toHaveBeenCalled();
    }
    expect(await confirmed).toBe(false);
    expect(enroll.isOpen).toBe(false);
    expect(TestBed.inject(Router).url).toContain('/login');
  });

  it('the end of the session leaves the recovery codes on screen until their button', async () => {
    const client = new DelegatedClient({
      [TOTP_CONFIRM]: [
        { ok: true, data: { recoveryCodes: ['a1b2-c3d4'] }, meta: { requestId: 'req-codes' } },
      ],
    });
    const fixture = await delegated(client);
    const enroll = TestBed.inject(PhxModalService).open(KeelTotpEnrollComponent, {
      data: { secret: 'JBSWY3DPEHPK3PXP', uri: 'otpauth://totp/keel:res1' },
    });
    await settle(fixture);
    const inside = <T extends HTMLElement>(selector: string): T => {
      const found = document.querySelector<T>(`keel-totp-enroll ${selector}`);
      if (found === null) {
        throw new Error(`nothing matches ${selector}`);
      }
      return found;
    };
    const code = inside<HTMLInputElement>('phx-input input');
    code.value = '123456';
    code.dispatchEvent(new Event('input'));
    inside('form').dispatchEvent(new Event('submit'));
    await settle(fixture);
    await settle(fixture);

    client.current = { ...BOOT, principal: null };
    client.expire();
    await settle(fixture);
    await settle(fixture);
    expect(TestBed.inject(Router).url).toContain('/login');
    expect(enroll.isOpen).toBe(true);
    expect(inside('[data-recovery]').textContent).toContain('a1b2-c3d4');

    inside('button.finish').click();
    expect(enroll.isOpen).toBe(false);
  });

  it('a return on the own will tells nothing', async () => {
    const client = new DelegatedClient({ [AUTH_SU_EXIT]: [DONE] }, [BOOT]);
    const fixture = await delegated(client);
    await TestBed.inject(KeelSu).exit();
    await settle(fixture);
    expect(fixture.nativeElement.querySelector('[data-acting-as]')).toBeNull();
    expect(toasts()).toEqual([]);
  });

  it('a logout refused because the entered session ended signs the own session out at the second try', async () => {
    const guest: Boot = { ...BOOT, principal: null };
    const client = new DelegatedClient({ [AUTH_LOGOUT]: [SU_ENDED, DONE] }, [BOOT, guest]);
    const fixture = await delegated(client);
    await TestBed.inject(Router).navigateByUrl('/logout');
    await settle(fixture);
    expect(client.callsOf(AUTH_LOGOUT)).toHaveLength(2);
    expect(TestBed.inject(Router).url).toBe('/login');
    expect(fixture.nativeElement.querySelector('keel-login')).not.toBeNull();
    expect(toasts()).toEqual([]);
  });
});
