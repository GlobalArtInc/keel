import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { provideKeelPanel } from '@globalart/keel-panel';
import type { Envelope } from '@globalart/keel/meta';
import { KeelActionRunner, KeelNavigation, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import {
  APP_CATALOG,
  APP_DEFAULTS,
  APP_INSTALL,
  HOSTING_CATALOG,
  HOSTING_INSTALL,
  HOSTING_SHOW,
  HOSTING_ZONE,
  NO_USER,
  SYSTEM_GET,
  USER_CREATE,
} from './apps';
import {
  APP_ID,
  APP_OFFERS,
  CATALOG_OFF,
  CATALOG_ON,
  DEFAULTS,
  DOMAIN,
  SYSTEM,
  TASK_ID,
  USERS,
  USER_ID,
  ZONE,
} from './apps.fixtures';
import { AppsInstallComponent } from './install.component';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const OTHER_ID = '01J9ZX0000000000000000OTHER';

const TWO_USERS = {
  ...DEFAULTS,
  user: null,
  users: [...USERS, { value: OTHER_ID, label: 'blog' }],
};

const BEGUN = {
  id: APP_ID,
  name: 'wordpress',
  url: `https://${DOMAIN}`,
  task: { id: TASK_ID },
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-apps' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 6; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  answers: Record<string, Envelope | Envelope[]> = {},
  prepare: (client: KeelMockClient) => void = () => undefined,
) {
  const client = new KeelMockClient({
    ...fixturesOf(readDump(DUMP, 'admin')),
    answers: {
      [HOSTING_CATALOG]: ok(CATALOG_ON),
      [SYSTEM_GET]: ok(SYSTEM),
      [APP_CATALOG]: ok(APP_OFFERS),
      [APP_DEFAULTS]: ok(DEFAULTS),
      [HOSTING_ZONE]: ok({ zone: null }),
      ...answers,
    },
  });
  prepare(client);
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelPanel(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const run = jest.spyOn(TestBed.inject(KeelActionRunner), 'run').mockResolvedValue(null);
  const navigation = TestBed.inject(KeelNavigation);
  const screen = jest.spyOn(navigation, 'screen').mockResolvedValue(true);
  const replace = jest.spyOn(navigation, 'replace').mockResolvedValue(true);
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', HOSTING_INSTALL);
  fixture.componentRef.setInput('params', { app: 'wordpress' });
  fixture.detectChanges();
  await settle(fixture);
  const root = fixture.nativeElement as HTMLElement;
  const form = (): AppsInstallComponent =>
    fixture.debugElement.query(By.directive(AppsInstallComponent))
      .componentInstance as AppsInstallComponent;
  return { fixture, client, run, screen, replace, root, form };
}

function element<T extends HTMLElement>(root: HTMLElement, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`${selector} is not on the page`);
  }
  return found;
}

function input(root: HTMLElement, field: string): HTMLInputElement {
  return element<HTMLInputElement>(root, `[data-field="${field}"] input`);
}

function type(root: HTMLElement, field: string, value: string): void {
  const control = input(root, field);
  control.value = value;
  control.dispatchEvent(new Event('input'));
}

function leaveDomain(root: HTMLElement): void {
  input(root, 'domain').dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
}

describe('the form of an installation', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('takes the login from the user until it is typed by hand', async () => {
    const { fixture, root, form } = await render({ [APP_DEFAULTS]: ok(TWO_USERS) });
    expect(input(root, 'adminLogin').value).toBe('');
    form()['user'].setValue(USER_ID);
    await settle(fixture);
    expect(input(root, 'adminLogin').value).toBe('shop');
    form()['user'].setValue(OTHER_ID);
    await settle(fixture);
    expect(input(root, 'adminLogin').value).toBe('blog');
    type(root, 'adminLogin', 'editor');
    form()['user'].setValue(USER_ID);
    await settle(fixture);
    expect(input(root, 'adminLogin').value).toBe('editor');
  });

  it('offers a DNS record only for a zone of this server', async () => {
    const { fixture, root } = await render({
      [HOSTING_ZONE]: [ok({ zone: null }), ok({ zone: ZONE })],
    });
    type(root, 'domain', 'elsewhere.example.org');
    leaveDomain(root);
    await settle(fixture);
    expect(root.querySelector('[data-field="dns"]')).toBeNull();
    type(root, 'domain', DOMAIN);
    leaveDomain(root);
    await settle(fixture);
    expect(root.querySelector('[data-field="dns"]')).not.toBeNull();
  });

  it('drops the answer about a domain that was typed over', async () => {
    const asked: Subject<Envelope>[] = [];
    const { fixture, root } = await render({}, (client) => {
      const call = client.call.bind(client);
      jest.spyOn(client, 'call').mockImplementation(((func: string, params?: unknown) => {
        if (func !== HOSTING_ZONE) {
          return call(func, params);
        }
        const answer = new Subject<Envelope>();
        asked.push(answer);
        return answer;
      }) as KeelMockClient['call']);
    });
    type(root, 'domain', DOMAIN);
    leaveDomain(root);
    type(root, 'domain', 'elsewhere.example.org');
    leaveDomain(root);
    expect(asked).toHaveLength(2);
    asked[1].next(ok({ zone: null }));
    asked[1].complete();
    asked[0].next(ok({ zone: ZONE }));
    asked[0].complete();
    await settle(fixture);
    expect(root.querySelector('[data-field="dns"]')).toBeNull();
  });

  it('sends what was typed without a word about the certificate', async () => {
    const { fixture, root, client, replace } = await render({
      [HOSTING_ZONE]: ok({ zone: ZONE }),
      [APP_INSTALL]: ok(BEGUN),
    });
    type(root, 'domain', DOMAIN);
    leaveDomain(root);
    type(root, 'title', 'My blog');
    type(root, 'adminEmail', 'admin@example.com');
    await settle(fixture);
    element(root, 'button.install').click();
    await settle(fixture);
    const [sent] = client.callsOf(APP_INSTALL);
    expect(sent.params).toEqual({
      app: 'wordpress',
      domain: DOMAIN,
      user: USER_ID,
      fields: { title: 'My blog', adminLogin: 'shop', adminEmail: 'admin@example.com' },
      dnsRecord: true,
      ip: DEFAULTS.ip,
    });
    expect(sent.options.idempotencyKey).toBeDefined();
    expect(replace).toHaveBeenCalledWith({ screen: HOSTING_SHOW, params: { id: APP_ID } });
  });

  it('asks for the empty fields before anything is sent', async () => {
    const { fixture, root, client } = await render();
    element(root, 'button.install').click();
    await settle(fixture);
    expect(client.callsOf(APP_INSTALL)).toHaveLength(0);
    expect(root.querySelector('[data-field="domain"] [data-invalid]')).not.toBeNull();
    expect(root.querySelector('[data-field="adminEmail"] [data-invalid]')).not.toBeNull();
    expect(root.querySelector('[data-field="adminLogin"] [data-invalid]')).toBeNull();
  });

  it('shows a refusal at its field and keeps what was typed', async () => {
    const { fixture, root, replace } = await render({
      [APP_INSTALL]: {
        ok: false,
        error: {
          code: 'validation',
          key: 'containers.app.error.domain',
          fields: [{ path: 'domain' }],
        },
      },
    });
    type(root, 'domain', 'www.example.com');
    type(root, 'title', 'My blog');
    type(root, 'adminEmail', 'admin@example.com');
    element(root, 'button.install').click();
    await settle(fixture);
    expect(root.querySelector('[data-field="domain"] [data-invalid]')).not.toBeNull();
    expect(root.querySelector('.refused')).not.toBeNull();
    expect(input(root, 'domain').value).toBe('www.example.com');
    expect(replace).not.toHaveBeenCalled();
  });

  it('leads to a new hosting user when the server has none', async () => {
    const { root, screen } = await render({
      [APP_DEFAULTS]: ok({
        ...DEFAULTS,
        user: null,
        users: [],
        blockers: [{ key: NO_USER, params: {}, text: 'There are no users yet' }],
      }),
    });
    element(root, '.create-user').click();
    expect(screen).toHaveBeenCalledWith({ screen: USER_CREATE, params: {} });
    expect(root.querySelector('.blocker')).toBeNull();
  });

  it('turns the containers on instead of asking for a domain', async () => {
    const { fixture, root, client, run } = await render({
      [HOSTING_CATALOG]: ok(CATALOG_OFF),
    });
    expect(root.querySelector('[data-field="domain"]')).toBeNull();
    expect(client.callsOf(APP_DEFAULTS)).toHaveLength(0);
    element(root, '.go').click();
    await settle(fixture);
    expect(run).toHaveBeenCalledTimes(1);
  });
});
