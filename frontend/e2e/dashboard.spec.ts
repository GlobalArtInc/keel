import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page, Response } from '@playwright/test';

const HOME = '/';
const PREF_SET = '/api/v1/call/settings.pref.set';
const ACCOUNTS_WIDGET = 'keel.widget.accounts';
const PROBLEMS_WIDGET = 'notify.problem.list';

function cards(page: Page): Locator {
  return page.locator('keel-home phx-widget-card');
}

function saved(page: Page): Promise<Response> {
  return page.waitForResponse(
    (response) => response.url().endsWith(PREF_SET) && response.request().method() === 'POST',
  );
}

async function pick(page: Page, selector: string): Promise<void> {
  await page.locator('keel-home button[data-action="home-settings"]').click();
  await page.locator(`.cdk-overlay-container ${selector}`).click();
}

keelTest.describe('dashboard', () => {
  keelTest(
    'root hides a card in the home settings, it stays hidden after a reload and comes back',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await page.goto(HOME);
      await expect(page).toHaveURL(/\/$/);
      const stat = page.locator(
        `keel-home keel-home-stat[data-widget-func="${ACCOUNTS_WIDGET}"] [data-stat-value]`,
      );
      await expect(stat).toHaveText(/^[\d,\s]+$/);
      const card = page.locator(`keel-home phx-widget-card[data-widget-func="${PROBLEMS_WIDGET}"]`);
      await expect(card).toHaveCount(1);
      await expect(cards(page).locator('phx-skeleton')).toHaveCount(0);
      const shown = await cards(page).count();

      const hiding = saved(page);
      await pick(page, `phx-dropdown-item[data-card="${PROBLEMS_WIDGET}"]`);
      expect(((await hiding) as { status(): number }).status()).toBe(200);
      await expect(card).toHaveCount(0);
      await expect(cards(page)).toHaveCount(shown - 1);

      await page.reload();
      await expect(stat).toHaveText(/^[\d,\s]+$/);
      await expect(card).toHaveCount(0);
      await expect(cards(page)).toHaveCount(shown - 1);

      const restoring = saved(page);
      await pick(page, 'phx-dropdown-item[data-action="restore"]');
      expect(((await restoring) as { status(): number }).status()).toBe(200);
      await expect(card).toHaveCount(1);
      await expect(cards(page)).toHaveCount(shown);
    },
  );
});
