import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_URL, STAND_PASSWORD } = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const NAME = 'Mail server';
const LIST = 'keel-list[data-list="keel.component.list"]';
const WIDE = { width: 1440, height: 900 };
const NARROW = { width: 390, height: 844 };
const EVERY_ROW = 1600;
const INSTALL_PATIENCE = 300_000;

const browser = await chromium.launch();
const context = await browser.newContext({
  baseURL: STAND_URL,
  ignoreHTTPSErrors: true,
  colorScheme: 'dark',
  locale: 'en-US',
  viewport: WIDE,
});

function rowOf(page) {
  return page
    .locator(`${LIST} phx-list-table .body [role="row"]`)
    .filter({ has: page.locator('[data-column="name"]', { hasText: NAME }) });
}

async function components(size) {
  const page = await context.newPage();
  await page.setViewportSize({ width: size.width, height: EVERY_ROW });
  await page.goto('/f/keel.component.list');
  await rowOf(page).waitFor();
  return page;
}

async function shoot(page, name) {
  await page.screenshot({ path: join(STAND_SCREENS, `${name}.png`) });
}

async function login() {
  const page = await context.newPage();
  await page.goto('/login');
  const form = page.locator('keel-login form[data-step="password"]');
  await form.locator('input[autocomplete="username"]').fill('root');
  await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
  await form.locator('button[type="submit"]').click();
  await page.locator('keel-layout').waitFor();
  await page.close();
}

async function shootConfirmation(size) {
  const page = await components(size);
  await rowOf(page).locator('.cell_check label').click();
  await page.locator(`${LIST} phx-toolbar button[data-action="on_install"]`).click();
  await page.getByRole('alertdialog').locator('.item').first().waitFor();
  await page.setViewportSize(size);
  await shoot(page, `confirm-${size.width}`);
  await page.close();
}

async function waitWhileReloading(page) {
  const installing = rowOf(page)
    .locator('[data-column="state"]')
    .filter({ hasText: /^\s*Installing/ });
  const deadline = Date.now() + INSTALL_PATIENCE;
  while (Date.now() < deadline) {
    await page.reload();
    await rowOf(page).waitFor();
    if (await installing.isVisible()) {
      return;
    }
    await page.waitForTimeout(500);
  }
  throw new Error(`${NAME} was not seen installing`);
}

try {
  await login();
  await shootConfirmation(WIDE);
  await shootConfirmation(NARROW);

  const wide = await components(WIDE);
  await wide.setViewportSize(WIDE);
  const narrow = await components(NARROW);
  writeFileSync(join(STAND_SCREENS, 'ready'), '');
  await waitWhileReloading(wide);
  await shoot(wide, `installing-${WIDE.width}`);
  await narrow.reload();
  await rowOf(narrow).waitFor();
  await shoot(narrow, `installing-${NARROW.width}`);
} catch (error) {
  for (const [nth, page] of context.pages().entries()) {
    await shoot(page, `failure-${nth}`);
  }
  throw error;
} finally {
  await browser.close();
}
