import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_URL, STAND_PASSWORD } = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const NAME = 'Mail server';
const SIZES = [
  { width: 1440, height: 900 },
  { width: 390, height: 844 },
];
const INSTALL_PATIENCE = 300_000;

const browser = await chromium.launch();
const page = await browser.newPage({
  baseURL: STAND_URL,
  ignoreHTTPSErrors: true,
  colorScheme: 'dark',
  locale: 'en-US',
  viewport: SIZES[0],
});
const list = page.locator('keel-list[data-list="keel.component.list"]');
const row = list
  .locator('phx-list-table .body [role="row"]')
  .filter({ has: page.locator('[data-column="name"]', { hasText: NAME }) });
const installing = row.locator('[data-column="state"]').filter({ hasText: /^\s*Installing/ });

async function shoot(name, subject) {
  for (const size of SIZES) {
    await page.setViewportSize(size);
    await subject.scrollIntoViewIfNeeded();
    await page.screenshot({ path: join(STAND_SCREENS, `${name}-${size.width}.png`) });
  }
  await page.setViewportSize(SIZES[0]);
}

async function waitWhileReloading(subject) {
  const deadline = Date.now() + INSTALL_PATIENCE;
  while (Date.now() < deadline) {
    await page.reload();
    await row.waitFor();
    if (await subject.isVisible()) {
      return;
    }
    await page.waitForTimeout(500);
  }
  throw new Error(`${NAME} was not seen installing`);
}

try {
  await page.goto('/login');
  const form = page.locator('keel-login form[data-step="password"]');
  await form.locator('input[autocomplete="username"]').fill('root');
  await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
  await form.locator('button[type="submit"]').click();
  await page.locator('keel-layout').waitFor();

  await page.goto('/f/keel.component.list');
  await row.locator('.cell_check label').click();
  await list.locator('phx-toolbar button[data-action="on_install"]').click();
  const dialog = page.getByRole('alertdialog');
  await dialog.locator('.item').first().waitFor();
  await shoot('confirm', dialog);
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();

  writeFileSync(join(STAND_SCREENS, 'ready'), '');
  await waitWhileReloading(installing);
  await shoot('installing', row);
} catch (error) {
  await page.screenshot({ path: join(STAND_SCREENS, 'failure.png'), fullPage: true });
  throw error;
} finally {
  await browser.close();
}
