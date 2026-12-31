import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { areaLink, menuItem, openArea } from './system-menu';

const WIDE = { width: 1440, height: 760 };
const PHONE = { width: 390, height: 844 };
const SCREEN = /\/f\/keel\.principal\.list$/;
const QUERY = 'users';

async function picture(page: Page, info: TestInfo, state: string): Promise<void> {
  const width = page.viewportSize()?.width;
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `area-click-${state}-${width}.png`),
    animations: 'disabled',
  });
}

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

  keelTest(
    'a click on an area opens its screen with its own strip and another click comes back',
    async ({ page, keel }, info) => {
      await page.setViewportSize(WIDE);
      await keel.asAdmin();
      await page.goto('/f/keel.principal.list');
      const settings = areaLink(page, 'system');
      const server = areaLink(page, 'monitor');
      const tabs = page.locator('phx-tab-bar [role="tab"]');
      await expect(settings).toHaveAttribute('aria-current', 'true');
      await expect(page.locator('phx-tab-bar [role="tab"][aria-selected="true"]')).toHaveCount(1);
      const opened = await tabs.count();

      await openArea(server);
      await expect(page).not.toHaveURL(SCREEN);
      await expect(server).toHaveAttribute('aria-current', 'true');
      await expect(server).toHaveClass(/\bshown\b/);
      await expect(tabs).toHaveCount(opened);
      await picture(page, info, 'aside');

      await openArea(settings);
      await expect(page).toHaveURL(SCREEN);
      await expect(tabs).toHaveCount(opened);

      await page.locator('keel-areas a[data-home]').click();
      await expect(page).toHaveURL(/\/$/);
      await expect(tabs).toHaveCount(1);
      await expect(page.locator('phx-tab-bar button.tally')).toHaveCount(0);
      await picture(page, info, 'home-alone');
      await openArea(server);
      await expect(page).not.toHaveURL(/\/$/);
      await expect(tabs).toHaveCount(opened);
      await expect(server).toHaveAttribute('aria-current', 'true');
      await picture(page, info, 'home');
    },
  );

  keelTest(
    'on a phone a click on another area keeps the drawer open over the same screen',
    async ({ page, keel }, info) => {
      await page.setViewportSize(PHONE);
      await keel.asAdmin();
      const menu = page.locator('phx-topbar').getByRole('button', { name: 'Menu', exact: true });
      const server = areaLink(page, 'monitor');

      await page.goto('/f/keel.principal.list');
      await menu.click();
      await openArea(server);
      await expect(server).toBeVisible();
      await expect(menuItem(page, 'task.list')).toBeVisible();
      await expect(page).toHaveURL(SCREEN);
      await picture(page, info, 'aside');

      await page.goto('/');
      await menu.click();
      await openArea(server);
      await expect(menuItem(page, 'task.list')).toBeVisible();
      await expect(page).toHaveURL(/\/$/);
      await picture(page, info, 'home');
    },
  );

  keelTest(
    'a click on another item keeps the number of tabs and its button adds one',
    async ({ page, keel }, info) => {
      await page.setViewportSize(WIDE);
      await keel.asReseller();
      await page.goto('/f/dns.zone.browse');
      const tabs = page.locator('phx-tab-bar [role="tab"]');
      await expect(menuItem(page, 'dns.zone.browse')).toHaveAttribute('aria-current', 'page');
      const opened = await tabs.count();

      await menuItem(page, 'dns.template.list').click();
      await expect(page).toHaveURL(/\/f\/dns\.template\.list$/);
      await expect(tabs).toHaveCount(opened);
      await picture(page, info, 'same-tab');

      const zones = page.locator('phx-sidebar phx-sidebar-item[data-func="dns.zone.browse"]');
      await zones.hover();
      await zones.getByRole('button', { name: 'Open in a new tab' }).click();
      await expect(page).toHaveURL(/\/f\/dns\.zone\.browse$/);
      await expect(tabs).toHaveCount(opened + 1);
      await picture(page, info, 'new-tab');
    },
  );

  keelTest(
    'the tab of a section is named after the item it shows',
    async ({ page, keel }, info) => {
      await page.setViewportSize(WIDE);
      await keel.asAdmin();
      await page.goto('/f/keel.principal.list');
      const tabs = page.locator('phx-tab-bar [role="tab"]');
      const current = page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
      await expect(current).toHaveText('Users');
      const opened = await tabs.count();

      await menuItem(page, 'keel.account.list').click();
      await expect(page).toHaveURL(/\/f\/keel\.account\.list$/);
      await expect(current).toHaveText('Accounts');
      await expect(tabs).toHaveCount(opened);
      await picture(page, info, 'tab-name');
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
