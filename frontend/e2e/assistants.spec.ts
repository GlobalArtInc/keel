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

async function shot(page: Page, info: TestInfo, name: string, heights: Heights): Promise<void> {
  for (const size of [
    { width: WIDE, height: heights.wide },
    { width: PHONE, height: heights.phone },
  ]) {
    await page.setViewportSize(size);
    await page.screenshot({
      path: join(info.config.rootDir, 'screens', `${name}-${size.width}.png`),
      animations: 'disabled',
    });
  }
  await page.setViewportSize({ width: WIDE, height: HEIGHT });
}

keelTest.use({
  viewport: { width: WIDE, height: HEIGHT },
  deviceScaleFactor: 2,
  colorScheme: 'dark',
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
        keelTest.setTimeout(180_000);
        const admin = await keelApi.as('admin');
        await reset(admin);
        await answered(admin.call('settings.pref.set', { key: 'lang', value: lang }));
        await keel.asAdmin();

        await page.goto(LIST_PAGE);
        const view = page.locator('keel-assistant-list');
        const toggle = view.locator('phx-toggle label');
        const create = view.locator('button[data-action="create"]');
        const rows = view.locator('phx-list-table .body [role="row"]');
        await expect(view.locator('[data-power]')).toBeVisible();
        await expect(create).toBeDisabled();
        await shot(page, info, `08-off-first-visit-${lang}`, { wide: 900, phone: 1100 });

        await toggle.click();
        await expect(create).toBeEnabled();
        await expect
          .poll(async () => {
            const state = await answered(admin.call<Power>('auth.assistant.state', {}));
            return state.enabled;
          })
          .toBe(true);
        await shot(page, info, `02-empty-${lang}`, { wide: 900, phone: 1100 });

        await create.click();
        const form = page.locator('keel-assistant-form');
        const pressed = form.locator('[data-days][aria-pressed="true"]');
        await expect(pressed).toHaveAttribute('data-days', '90');
        await shot(page, info, `04-form-${lang}`, { wide: 1600, phone: 2000 });
        await form.locator('[data-control="change"] label').click();
        await form.locator('[data-control="remove"] label').click();
        await expect(pressed).toHaveAttribute('data-days', '30');
        await expect(form.locator('[data-risk="on"]')).toBeVisible();
        await shot(page, info, `05-form-rights-${lang}`, { wide: 1600, phone: 2100 });

        await form.locator('keel-field[data-field="name"] input').fill(DNS_TOKEN);
        await form.locator('button.save').click();
        const issued = form.locator('keel-assistant-issued');
        const origin = new URL(page.url()).origin;
        await expect(issued.locator('pre')).toContainText(`${origin}/mcp`);
        await expect(issued.locator('pre')).toContainText('Bearer ');
        await expect(issued.locator('[data-certificate]')).toBeVisible();
        await shot(page, info, `06-token-once-${lang}`, { wide: 1500, phone: 1900 });
        await page.emulateMedia({ colorScheme: 'light' });
        await shot(page, info, `06-token-once-light-${lang}`, { wide: 1500, phone: 1900 });
        await page.emulateMedia({ colorScheme: 'dark' });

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
        await expect(rows).toHaveCount(4);
        await expect(view.locator('[data-expiry="soon"]')).toHaveCount(1);
        await expect(view.locator('[data-expiry="expired"]')).toHaveCount(1);
        await shot(page, info, `03-list-${lang}`, { wide: 900, phone: 1600 });

        const menu = rows.filter({ hasText: DNS_TOKEN }).locator('.cell_actions button');
        await menu.click();
        await page.getByRole('menuitem').nth(0).click();
        await expect(page).toHaveURL(/\/f\/audit\.list\?search=assistant/);

        await page.goto(LIST_PAGE);
        await menu.click();
        await page.getByRole('menuitem').nth(1).click();
        const confirm = page.getByRole('alertdialog');
        await expect(confirm).toContainText(DNS_TOKEN);
        await shot(page, info, `07-revoke-${lang}`, { wide: 900, phone: 900 });
        await confirm
          .getByRole('button', { name: await word(lang, REVOKE_WORD), exact: true })
          .click();
        await expect(rows).toHaveCount(3);

        await page.goto(LIST_PAGE);
        await expect(rows).toHaveCount(3);
        await toggle.click();
        await expect(create).toBeDisabled();
        await page.goto(LIST_PAGE);
        await expect(create).toBeDisabled();
        await expect(rows).toHaveCount(3);
        await shot(page, info, `01-off-${lang}`, { wide: 900, phone: 1600 });
      },
    );
  }
});
