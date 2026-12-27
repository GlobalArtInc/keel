import { expect, keelTest } from '@globalart/keel/testing/playwright';
import { areaLink, menuItem, openArea } from './system-menu';

const PHONE = { width: 390, height: 844 };
const QUERY = 'users';

keelTest.describe('menu', () => {
  keelTest(
    'the search says where a screen stands and Enter opens the first one found',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await page.locator('keel-areas').hover();
      await expect(page.locator('phx-sidebar')).toHaveClass(/\bfloating\b/);
      const search = page.locator('keel-menu-head phx-sidebar-search');
      await search.getByRole('button', { name: 'Search', exact: true }).click();
      const field = search.getByRole('textbox');
      await field.fill(QUERY);
      const first = page.locator('keel-menu-hits a[data-hit]').first();
      await expect(first).toHaveAttribute('data-hit', 'keel.principal.list');
      await expect(first.locator('.place')).toHaveText('Settings, Access');

      await field.press('Enter');
      await expect(page).toHaveURL(/\/f\/keel\.principal\.list$/);
      await expect(page.locator('keel-menu-hits')).toHaveCount(0);
    },
  );

  keelTest(
    'on a phone the areas stand beside the menu, an area keeps it open and a screen closes it',
    async ({ page, keel }) => {
      await page.setViewportSize(PHONE);
      await keel.asUser();
      const area = areaLink(page, 'dns/zones');
      const report = menuItem(page, 'dns.report.zones');
      await expect(area).toBeHidden();

      await page.locator('phx-topbar').getByRole('button', { name: 'Menu', exact: true }).click();
      await openArea(area);
      await expect(area).toBeVisible();
      await expect(report).toBeVisible();

      await report.click();
      await expect(page).toHaveURL(/\/f\/dns\.report\.zones$/);
      await expect(area).toBeHidden();
    },
  );

  keelTest('the sign above the areas leads home', async ({ page, keel }) => {
    await keel.asAdmin();
    await page.goto('/f/keel.principal.list');
    const home = page.locator('keel-areas a[data-home]');
    const settings = areaLink(page, 'system');
    await expect(settings).toHaveAttribute('aria-current', 'true');
    await expect(home).not.toHaveAttribute('aria-current', 'page');

    await home.click();
    await expect(page).toHaveURL(/\/$/);
    await expect(home).toHaveAttribute('aria-current', 'page');
    await expect(settings).not.toHaveAttribute('aria-current', 'true');

    await areaLink(page, 'monitor').hover();
    await expect(page.locator('phx-sidebar')).toHaveAttribute('data-menu', 'monitor');
  });
});
