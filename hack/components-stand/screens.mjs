import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_URL, STAND_PASSWORD } = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const NAME = 'Mail server';
const PLAIN = 'FTP server';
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

function rowOf(page, name = NAME) {
  return page.locator(`${LIST} [role="row"]`).filter({ hasText: name });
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

async function onlyTurnOn(page) {
  const buttons = page
    .locator(`${LIST} phx-toolbar`)
    .getByRole('button', { name: 'Turn on', exact: true });
  await buttons.first().waitFor();
  const count = await buttons.count();
  if (count !== 1) {
    throw new Error(`the action bar shows ${count} buttons Turn on, not one`);
  }
  return buttons;
}

async function shootConfirmation(size, names, kind) {
  const page = await components(size);
  await onlyTurnOn(page);
  for (const name of names) {
    await rowOf(page, name).locator('.cell_check label, .card__check label').click();
  }
  await page.setViewportSize(size);
  const turnOn = await onlyTurnOn(page);
  await shoot(page, `bar${kind}-${size.width}`);
  await turnOn.click();
  await page.getByRole('alertdialog').locator('.item').first().waitFor();
  await shoot(page, `confirm${kind}-${size.width}`);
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
  for (const size of [WIDE, NARROW]) {
    await shootConfirmation(size, [NAME], '');
    await shootConfirmation(size, [NAME, PLAIN], '-mixed');
  }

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
