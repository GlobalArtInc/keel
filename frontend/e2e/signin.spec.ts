import { randomBytes } from 'node:crypto';
import {
  expect,
  keelTest,
  type KeelApi,
  type KeelApiSession,
} from '@globalart/keel/testing/playwright';
import type { Page } from '@playwright/test';
import { URI, type TOTP } from 'otpauth';
import { serveOidc, type OidcPerson, type OidcProvider } from './oidc-provider';
import { openSystemScreen, type SystemScreen } from './system-menu';

const TAG = '@signin';
const URL_VARIABLE = 'KEEL_E2E_SIGNIN_URL';
const LOGIN_VARIABLE = 'KEEL_E2E_SIGNIN_LOGIN';
const PASSWORD_VARIABLE = 'KEEL_E2E_SIGNIN_PASSWORD';
const TOTP_LOGIN_VARIABLE = 'KEEL_E2E_SIGNIN_TOTP_LOGIN';
const TOTP_PASSWORD_VARIABLE = 'KEEL_E2E_SIGNIN_TOTP_PASSWORD';
const KEY_LOGIN_VARIABLE = 'KEEL_E2E_SIGNIN_KEY_LOGIN';
const KEY_PASSWORD_VARIABLE = 'KEEL_E2E_SIGNIN_KEY_PASSWORD';
const ACCOUNT_VARIABLE = 'KEEL_E2E_SIGNIN_ACCOUNT';
const SECURITY = '/f/auth.totp.enroll';
const GROUP = 'keel-staff';
const ATTEMPT_PREFIX = 'keel.signin.';
const STEP_MARGIN_MS = 5_000;

const METHODS_SCREEN: SystemScreen = {
  group: 'system',
  section: 'Access',
  tab: 'Sign-in methods',
  title: 'Sign-in methods',
  func: 'auth.method.list',
  view: 'list',
};

type Answer = 'Continue' | 'Cancel';

interface Created {
  id: string;
}

interface Method extends Created {
  name: string;
}

interface Shown {
  name: string;
  redirect: string;
}

interface Started {
  url: string;
  state: string;
  binder: string;
}

interface Enrolled {
  uri: string;
}

interface GroupAccess {
  audience: 'group';
  group: string;
  createLogin: boolean;
  account: string;
  level: 'user';
}

function required(variable: string): string {
  const value = process.env[variable];
  if (value === undefined || value === '') {
    throw new Error(`${variable} is not set; hack/e2e.sh exports it for the ${TAG} run`);
  }
  return value;
}

function tag(): string {
  return randomBytes(4).toString('hex');
}

function someone(changes: Partial<OidcPerson> = {}): OidcPerson {
  const name = `person.${tag()}`;
  return {
    sub: tag(),
    email: `${name}@example.org`,
    preferred_username: name,
    groups: [],
    ...changes,
  };
}

async function called<T>(session: KeelApiSession, func: string, params: unknown): Promise<T> {
  const envelope = await session.call<T>(func, params);
  if (!envelope.ok) {
    throw new Error(`${func} refused ${session.login}: ${envelope.error.key}`);
  }
  return envelope.data;
}

async function addMethod(
  api: KeelApi,
  provider: OidcProvider,
  access?: GroupAccess,
): Promise<Method> {
  const name = `Provider ${tag()}`;
  const admin = await api.as('admin');
  const { id } = await called<Created>(admin, 'auth.method.create', {
    kind: 'oidc',
    name,
    issuer: provider.issuer,
    clientId: provider.clientId,
    secret: provider.clientSecret,
    ...access,
  });
  return { id, name };
}

async function linkOverApi(
  session: KeelApiSession,
  password: string,
  method: Method,
  provider: OidcProvider,
): Promise<void> {
  const started = await called<Started>(session, 'auth.identity.link', {
    method: method.id,
    current: password,
  });
  const back = await provider.approve(started.url);
  await called(session, 'auth.identity.confirm', {
    method: method.id,
    state: started.state,
    binder: started.binder,
    code: back.searchParams.get('code'),
  });
}

async function throughProvider(page: Page, method: Method, answer: Answer): Promise<void> {
  await page.getByRole('button', { name: `Continue with ${method.name}`, exact: true }).click();
  await page.getByRole('button', { name: answer, exact: true }).click();
}

async function expectSignedIn(page: Page, login: string): Promise<void> {
  await expect(page.locator('keel-layout')).toBeVisible();
  await page.locator('keel-rail [data-rail="user"] button').click();
  await expect(page.locator('phx-user-menu')).toContainText(login);
  await page.keyboard.press('Escape');
}

async function expectSignedOut(page: Page): Promise<void> {
  await page.goto(SECURITY);
  await expect(page).toHaveURL(/\/login\?returnTo=/);
  await expect(page.locator('keel-login form[data-step="password"]')).toBeVisible();
}

async function keptAttempts(page: Page): Promise<string[]> {
  return page.evaluate(
    (prefix) => Object.keys(localStorage).filter((key) => key.startsWith(prefix)),
    ATTEMPT_PREFIX,
  );
}

async function settledStep(totp: TOTP): Promise<number> {
  const period = totp.period * 1000;
  const now = Date.now();
  const step = Math.floor(now / period);
  const left = period - (now % period);
  if (left >= STEP_MARGIN_MS) {
    return step;
  }
  await new Promise((done) => setTimeout(done, left));
  return step + 1;
}

function codeAt(totp: TOTP, step: number): string {
  return totp.generate({ timestamp: step * totp.period * 1000 });
}

keelTest.use({ baseURL: process.env[URL_VARIABLE] });

keelTest.describe(`sign-in methods ${TAG}`, () => {
  let provider: OidcProvider;

  keelTest.beforeEach(async () => {
    provider = await serveOidc();
  });

  keelTest.afterEach(async () => {
    await provider.close();
  });

  keelTest(
    'root adds an OpenID Connect method after checking the connection',
    async ({ page, keel, keelApi, baseURL }) => {
      const name = `Provider ${tag()}`;
      await keel.asAdmin();
      await openSystemScreen(page, METHODS_SCREEN);
      const list = page.locator('keel-list[data-list="auth.method.list"]');
      await list.getByRole('button', { name: 'Add a method' }).click();

      const form = page.locator('keel-method-form');
      const card = form.getByRole('radio', { name: 'OpenID Connect' });
      await card.click();
      await expect(card).toBeChecked();
      const field = (label: string) =>
        form.getByRole('group', { name: label, exact: true }).locator('input');
      await field('Name on the button').fill(name);
      await field('Issuer address').fill(provider.issuer);
      await field('Client ID').fill(provider.clientId);
      await field('Client secret').fill(provider.clientSecret);

      const redirect = form.getByRole('textbox', { name: 'Redirect address' });
      await expect(redirect).toHaveValue(/\/auth\/callback\/[0-9a-z]{26}$/);
      const shown = await redirect.inputValue();
      const id = shown.slice(shown.lastIndexOf('/') + 1);
      expect(shown).toBe(`${baseURL}/auth/callback/${id}`);

      await form.getByRole('button', { name: 'Check the connection' }).click();
      await expect(form.getByText('The provider accepts the client and its secret')).toBeVisible();
      await form.getByRole('button', { name: 'Add', exact: true }).click();
      await expect(list.locator('.body [role="row"]').filter({ hasText: name })).toBeVisible();

      const admin = await keelApi.as('admin');
      const stored = await called<Shown>(admin, 'auth.method.get', { id });
      expect([stored.name, stored.redirect]).toEqual([name, shown]);
    },
  );

  keelTest(
    'a user links an account on the Security page and signs in with it',
    async ({ page, keel, keelApi, baseURL }) => {
      const login = required(LOGIN_VARIABLE);
      const password = required(PASSWORD_VARIABLE);
      const method = await addMethod(keelApi, provider);
      const person = someone();
      provider.signsIn(person);

      await keel.login(login, password);
      await page.goto(SECURITY);
      const row = page.locator('keel-security-row').filter({ hasText: method.name });
      await row.getByRole('button', { name: 'Link', exact: true }).click();
      const dialog = page.getByRole('dialog');
      await dialog.locator('input[autocomplete="current-password"]').fill(password);
      await dialog.locator('button[type="submit"]').click();
      await page.getByRole('button', { name: 'Continue', exact: true }).click();
      await expect(page.getByText(`${method.name} (${person.email}) is linked`)).toBeVisible();
      await expect(page).toHaveURL(`${baseURL}${SECURITY}`);
      await expect(row.getByRole('button', { name: 'Unlink', exact: true })).toBeVisible();
      expect(await keptAttempts(page)).toEqual([]);

      await keel.logout();
      await throughProvider(page, method, 'Continue');
      await expectSignedIn(page, login);
      await expect(page).toHaveURL(`${baseURL}/`);
      expect(await keptAttempts(page)).toEqual([]);
    },
  );

  keelTest(
    'a sign-in cancelled at the provider leads back to the form',
    async ({ page, keelApi }) => {
      const method = await addMethod(keelApi, provider);

      await page.goto('/login');
      await throughProvider(page, method, 'Cancel');
      const callback = page.locator('keel-callback');
      await expect(callback.getByRole('alert')).toContainText('The sign-in was cancelled');
      await callback.getByRole('link', { name: 'Back to sign in' }).click();
      await expect(page.locator('keel-login form[data-step="password"]')).toBeVisible();
      await expectSignedOut(page);
    },
  );

  keelTest(
    'an account nobody linked is refused though its mail names a login',
    async ({ page, keelApi }) => {
      const login = required(LOGIN_VARIABLE);
      const method = await addMethod(keelApi, provider);
      provider.signsIn(someone({ email: `${login}@example.org`, preferred_username: login }));

      await page.goto('/login');
      await throughProvider(page, method, 'Continue');
      await expect(page.locator('keel-callback').getByRole('alert')).toContainText(
        'is not linked to any login',
      );
      await expectSignedOut(page);
    },
  );

  keelTest(
    'a login with a second factor is asked for the code after the provider',
    async ({ page, keelApi }) => {
      const login = required(TOTP_LOGIN_VARIABLE);
      const password = required(TOTP_PASSWORD_VARIABLE);
      const method = await addMethod(keelApi, provider);
      provider.signsIn(someone());
      const session = await keelApi.login(login, password);
      await linkOverApi(session, password, method, provider);
      const { uri } = await called<Enrolled>(session, 'auth.totp.enroll', {});
      const totp = URI.parse(uri) as TOTP;
      await called(session, 'auth.totp.confirm', {
        code: codeAt(totp, (await settledStep(totp)) - 1),
      });

      await page.goto('/login');
      await throughProvider(page, method, 'Continue');
      const form = page.locator('keel-login form[data-step="code"]');
      await form
        .locator('input[autocomplete="one-time-code"]')
        .fill(codeAt(totp, await settledStep(totp)));
      await form.locator('button[type="submit"]').click();
      await expectSignedIn(page, login);
    },
  );

  keelTest(
    'a member of the group gets a new login and everybody else is refused',
    async ({ page, keelApi }) => {
      const method = await addMethod(keelApi, provider, {
        audience: 'group',
        group: GROUP,
        createLogin: true,
        account: required(ACCOUNT_VARIABLE),
        level: 'user',
      });

      provider.signsIn(someone({ groups: ['visitors'] }));
      await page.goto('/login');
      await throughProvider(page, method, 'Continue');
      const callback = page.locator('keel-callback');
      await expect(callback.getByRole('alert')).toContainText('You are not in the group');
      await callback.getByRole('link', { name: 'Back to sign in' }).click();

      const member = someone({ groups: [GROUP] });
      provider.signsIn(member);
      await throughProvider(page, method, 'Continue');
      await expectSignedIn(page, member.preferred_username);
    },
  );

  keelTest('a passkey added on the Security page signs in', async ({ page, keel }) => {
    const login = required(KEY_LOGIN_VARIABLE);
    const password = required(KEY_PASSWORD_VARIABLE);
    const name = `Key ${tag()}`;
    const devtools = await page.context().newCDPSession(page);
    await devtools.send('WebAuthn.enable');
    await devtools.send('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2',
        transport: 'internal',
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });

    await keel.login(login, password);
    await page.goto(SECURITY);
    const row = page.locator('keel-security-row').filter({ hasText: 'Passkeys' });
    await row.getByRole('button', { name: 'Add', exact: true }).click();
    const dialog = page.getByRole('dialog');
    await dialog.locator('input[autocomplete="current-password"]').fill(password);
    await dialog.getByRole('textbox', { name: 'Name of the passkey' }).fill(name);
    await dialog.locator('button[type="submit"]').click();
    await expect(row).toContainText(`${name}, added`);

    await keel.logout();
    await page.getByRole('button', { name: 'Use a passkey', exact: true }).click();
    await expectSignedIn(page, login);
  });

  keelTest(
    'turning a method off ends its sessions and takes its button away',
    async ({ page, keelApi }) => {
      const login = required(LOGIN_VARIABLE);
      const password = required(PASSWORD_VARIABLE);
      const method = await addMethod(keelApi, provider);
      const other = await addMethod(keelApi, provider);
      provider.signsIn(someone());
      await linkOverApi(await keelApi.login(login, password), password, method, provider);

      await page.goto('/login');
      await throughProvider(page, method, 'Continue');
      await expectSignedIn(page, login);

      const admin = await keelApi.as('admin');
      await called(admin, 'auth.method.disable', { id: method.id });
      await expectSignedOut(page);
      await expect(
        page.getByRole('button', { name: `Continue with ${other.name}`, exact: true }),
      ).toBeVisible();
      await expect(
        page.getByRole('button', { name: `Continue with ${method.name}`, exact: true }),
      ).toHaveCount(0);
    },
  );
});
