import type { Catalogue } from '@globalart/keel/client';
import { lookup, type Envelope } from '@globalart/keel/meta';
import {
  API_PREFIX,
  E2E_LOGINS,
  expect,
  keelBaseUrl,
  keelTest,
  type KeelApiSession,
} from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';

type Lang = 'en' | 'ru';

type Scheme = 'dark' | 'light';

interface Rows<T> {
  data: T[];
}

interface Found {
  id: string;
}

interface Person extends Found {
  login: string;
}

interface Power {
  enabled: boolean;
}

interface Asked {
  name: string;
  principalId: string;
  change?: boolean;
  ipAllow?: string[];
  expiresAt?: string;
}

interface Heights {
  wide: number;
  phone: number;
}

interface Theme {
  scheme: Scheme;
  suffix: string;
}

interface Server {
  url: string;
  headers: Record<string, string>;
}

interface Servers {
  keel: Server;
}

interface Config {
  mcpServers: Servers;
}

interface Tool {
  name: string;
}

interface Tools {
  tools: Tool[];
}

interface Rpc {
  result?: Tools;
}

interface Connection {
  status: number;
  tools: string[];
}

interface Swap {
  real: string;
  fake: string;
}

const LIST_PAGE = '/f/auth.assistant.list';
const SWITCH = 'keel.assistant.enabled';
const REVOKE_WORD = 'auth.assistant.action.revoke';
const LANGS: readonly Lang[] = ['en', 'ru'];
const WIDE = 1440;
const PHONE = 390;
const HEIGHT = 900;
const DAY_MS = 86_400_000;
const LAPSE_MS = 5_000;
const ZONE_TOKEN = 'Zone reports';
const DNS_TOKEN = 'DNS helper';
const OPTIONS_ROUTE = `**${API_PREFIX}/call/auth.assistant.options`;
const MCP_VERSION = '2025-11-25';
const STAND_IN = '0a1b2c3d4e5f60718293a4b5c6d7e8f9';
const PREFIX_LENGTH = 4;
const THEMES: readonly Theme[] = [
  { scheme: 'dark', suffix: '' },
  { scheme: 'light', suffix: '-light' },
];

async function answered<T>(call: Promise<Envelope<T>>): Promise<T> {
  const envelope = await call;
  if (!envelope.ok) {
    throw new Error(`the call was refused: ${envelope.error.key}`);
  }
  return envelope.data;
}

async function reset(admin: KeelApiSession): Promise<void> {
  const listed = await answered(admin.call<Rows<Found>>('auth.assistant.list', {}));
  for (const row of listed.data) {
    await answered(admin.call('auth.token.revoke', { id: row.id }));
  }
  await answered(admin.call('settings.set', { key: SWITCH, value: false }));
}

async function personId(admin: KeelApiSession, login: string): Promise<string> {
  const found = await answered(admin.call<Rows<Person>>('keel.principal.list', { search: login }));
  const person = found.data.find((row) => row.login === login);
  if (person === undefined) {
    throw new Error(`there is no ${login}`);
  }
  return person.id;
}

async function word(lang: Lang, key: string): Promise<string> {
  const response = await fetch(`${keelBaseUrl()}${API_PREFIX}/i18n?lang=${lang}`);
  const catalogue = await answered<Catalogue>(response.json());
  const found = lookup(catalogue.messages, key);
  if (found === undefined) {
    throw new Error(`the ${lang} catalogue has no ${key}`);
  }
  return found;
}

async function enabled(admin: KeelApiSession): Promise<boolean> {
  const state = await answered(admin.call<Power>('auth.assistant.state', {}));
  return state.enabled;
}

async function connect(server: Server): Promise<Connection> {
  const response = await fetch(server.url, {
    method: 'POST',
    headers: {
      ...server.headers,
      'content-type': 'application/json',
      'mcp-protocol-version': MCP_VERSION,
    },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }),
  });
  if (!response.ok) {
    return { status: response.status, tools: [] };
  }
  const answer = (await response.json()) as Rpc;
  return { status: response.status, tools: (answer.result?.tools ?? []).map((tool) => tool.name) };
}

function standIn(secret: string): string {
  const filler = STAND_IN.repeat(Math.ceil(secret.length / STAND_IN.length));
  return secret.slice(0, PREFIX_LENGTH) + filler.slice(0, secret.length - PREFIX_LENGTH);
}

async function disguise(page: Page, secret: string): Promise<void> {
  const swap: Swap = { real: secret, fake: standIn(secret) };
  await page.evaluate(({ real, fake }) => {
    const hide = (): void => {
      const walker = document.createTreeWalker(document.body);
      for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
        if (node instanceof Text && node.data.includes(real)) {
          node.data = node.data.replaceAll(real, fake);
        }
        if (node instanceof HTMLInputElement || node instanceof HTMLTextAreaElement) {
          if (node.value.includes(real)) {
            node.value = node.value.replaceAll(real, fake);
          }
        }
        if (node instanceof Element) {
          for (const attribute of Array.from(node.attributes)) {
            if (attribute.value.includes(real)) {
              attribute.value = attribute.value.replaceAll(real, fake);
            }
          }
        }
      }
    };
    hide();
    new MutationObserver(hide).observe(document.body, {
      subtree: true,
      childList: true,
      characterData: true,
      attributes: true,
    });
  }, swap);
}

async function shot(
  page: Page,
  info: TestInfo,
  state: string,
  lang: Lang,
  heights: Heights,
): Promise<void> {
  for (const theme of THEMES) {
    await page.emulateMedia({ colorScheme: theme.scheme });
    for (const size of [
      { width: WIDE, height: heights.wide },
      { width: PHONE, height: heights.phone },
    ]) {
      await page.setViewportSize(size);
      const name = `${state}${theme.suffix}-${lang}-${size.width}.png`;
      await page.screenshot({
        path: join(info.config.rootDir, 'screens', name),
        animations: 'disabled',
      });
    }
  }
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.setViewportSize({ width: WIDE, height: HEIGHT });
}

keelTest.use({
  viewport: { width: WIDE, height: HEIGHT },
  deviceScaleFactor: 2,
  colorScheme: 'dark',
  trace: 'off',
});

keelTest.describe('assistant access', () => {
  keelTest.afterEach(async ({ keelApi }) => {
    const admin = await keelApi.as('admin');
    await reset(admin);
    await answered(admin.call('settings.pref.set', { key: 'lang', value: 'en' }));
  });

  for (const lang of LANGS) {
    keelTest(
      `root lets assistants connect, issues, reviews and revokes tokens in ${lang}`,
      async ({ page, keel, keelApi }, info) => {
        keelTest.setTimeout(300_000);
        const admin = await keelApi.as('admin');
        await reset(admin);
        await answered(admin.call('settings.pref.set', { key: 'lang', value: lang }));
        const root = await personId(admin, E2E_LOGINS.admin);
        await keel.asAdmin();

        await page.goto(LIST_PAGE);
        const view = page.locator('keel-assistant-list');
        const power = view.locator('[data-power]');
        const toggle = view.locator('phx-toggle label');
        const create = view.locator('button[data-action="create"]');
        const rows = view.locator('phx-list-table .body [role="row"]');
        await expect(power).toBeVisible();
        await expect(create).toBeDisabled();
        await shot(page, info, '08-off-first-visit', lang, { wide: 900, phone: 1100 });

        await toggle.click();
        await expect(create).toBeEnabled();
        await expect.poll(() => enabled(admin)).toBe(true);
        await shot(page, info, '02-empty', lang, { wide: 900, phone: 1100 });

        const form = page.locator('keel-assistant-form');
        const user = form.locator('keel-field[data-field="principalId"] .trigger');
        await page.route(OPTIONS_ROUTE, (route) =>
          route.fulfill({
            json: {
              ok: true,
              data: { data: [{ value: root, label: E2E_LOGINS.admin }], more: false },
              meta: { requestId: 'only-the-caller' },
            },
          }),
        );
        await create.click();
        await expect(user).toContainText(E2E_LOGINS.admin);
        await expect(form.locator('.create-user')).toBeVisible();
        await shot(page, info, '09-form-only-me', lang, { wide: 1600, phone: 2100 });
        await page.unroute(OPTIONS_ROUTE);

        await page.goto(LIST_PAGE);
        await create.click();
        const pressed = form.locator('[data-days][aria-pressed="true"]');
        await expect(pressed).toHaveAttribute('data-days', '90');
        await expect(user).toContainText(E2E_LOGINS.admin);
        await shot(page, info, '04-form', lang, { wide: 1600, phone: 2000 });
        await form.locator('[data-control="change"] label').click();
        await form.locator('[data-control="remove"] label').click();
        await expect(pressed).toHaveAttribute('data-days', '30');
        await expect(form.locator('[data-risk="on"]')).toBeVisible();
        await shot(page, info, '05-form-rights', lang, { wide: 1600, phone: 2100 });

        await form.locator('keel-field[data-field="name"] input').fill(DNS_TOKEN);
        await form.locator('button.save').click();
        const issued = form.locator('keel-assistant-issued');
        await expect(issued.locator('pre')).toBeVisible();
        const config = JSON.parse((await issued.locator('pre').textContent()) ?? '') as Config;
        const server = config.mcpServers.keel;
        const secret = (server.headers['Authorization'] ?? '').replace('Bearer ', '');
        expect(secret.startsWith('kmt_')).toBe(true);
        await disguise(page, secret);
        expect(server.url).toBe(`${new URL(page.url()).origin}/mcp`);
        const connected = await connect(server);
        expect(connected.status).toBe(200);
        expect(connected.tools).toContain('keel_read');
        await expect(issued.locator('[data-certificate]')).toBeVisible();
        await shot(page, info, '06-token-once', lang, { wide: 1500, phone: 1900 });
        expect((await page.content()).includes(secret)).toBe(false);

        const alice = await personId(admin, E2E_LOGINS.user);
        const reseller = await personId(admin, E2E_LOGINS.reseller);
        const asked: Asked[] = [
          { name: ZONE_TOKEN, principalId: alice },
          {
            name: 'Night checks',
            principalId: reseller,
            change: true,
            ipAllow: ['198.51.100.7/32'],
            expiresAt: new Date(Date.now() + 5 * DAY_MS).toISOString(),
          },
          {
            name: 'Trial',
            principalId: alice,
            expiresAt: new Date(Date.now() + LAPSE_MS).toISOString(),
          },
        ];
        for (const token of asked) {
          await answered(admin.call('auth.assistant.create', token));
        }
        await new Promise((done) => setTimeout(done, LAPSE_MS));

        await page.goto(LIST_PAGE);
        await expect(power).toBeVisible();
        await expect(rows).toHaveCount(4);
        await expect(view.locator('[data-expiry="soon"]')).toHaveCount(1);
        await expect(view.locator('[data-expiry="expired"]')).toHaveCount(1);
        await shot(page, info, '03-list', lang, { wide: 900, phone: 1600 });

        const menu = rows.filter({ hasText: DNS_TOKEN }).locator('.cell_actions button');
        await menu.click();
        await page.getByRole('menuitem').nth(0).click();
        await expect(page).toHaveURL(/\/f\/audit\.list\?search=assistant/);

        await page.goto(LIST_PAGE);
        await expect(power).toBeVisible();
        await menu.click();
        await page.getByRole('menuitem').nth(1).click();
        const confirm = page.getByRole('alertdialog');
        await expect(confirm).toContainText(DNS_TOKEN);
        await shot(page, info, '07-revoke', lang, { wide: 900, phone: 900 });
        await confirm
          .getByRole('button', { name: await word(lang, REVOKE_WORD), exact: true })
          .click();
        await expect(rows).toHaveCount(3);
        expect((await connect(server)).status).toBe(401);

        await page.goto(LIST_PAGE);
        await expect(power).toBeVisible();
        await expect(rows).toHaveCount(3);
        await toggle.click();
        await expect.poll(() => enabled(admin)).toBe(false);
        await page.goto(LIST_PAGE);
        await expect(power).toBeVisible();
        await expect(create).toBeDisabled();
        await expect(rows).toHaveCount(3);
        await shot(page, info, '01-off', lang, { wide: 900, phone: 1600 });
      },
    );
  }
});
