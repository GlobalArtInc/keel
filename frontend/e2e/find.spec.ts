import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';

const WIDE = { width: 1440, height: 760 };
const PHONE = { width: 390, height: 844 };
const START = '/f/keel.principal.list';
const ZONE_LIST = '/f/dns.zone.browse';
const ZONES = /\/f\/dns\.zone\.browse/;

async function picture(page: Page, info: TestInfo, state: string): Promise<void> {
  const width = page.viewportSize()?.width;
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `find-${state}-${width}.png`),
    animations: 'disabled',
  });
}

keelTest.describe('find', () => {
  keelTest('Ctrl+K leads from another product to Zones', async ({ page, keel }, info) => {
    await page.setViewportSize(WIDE);
    await keel.asAdmin();
    const active = page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
    await page.goto(ZONE_LIST);
    await expect(active).toHaveAccessibleName('Zones');
    await page.goto(START);
    await expect(active).toHaveCount(1);

    const search = page.locator('phx-modal');
    const field = search.getByRole('combobox');
    await page.keyboard.press('Control+k');
    await expect(field).toBeFocused();
    await expect(search.getByRole('option').first()).toBeVisible();
    await picture(page, info, 'empty');

    await field.fill('zo');
    await expect(
      search.getByRole('option', { selected: true }).locator('.option__label'),
    ).toHaveText('Zones');
    await picture(page, info, 'query');
    await page.emulateMedia({ colorScheme: 'dark' });
    await picture(page, info, 'dark');

    await field.press('Enter');
    await expect(page).toHaveURL(ZONES);
    await expect(search).toHaveCount(0);
    await expect(active).toHaveAccessibleName('Zones');
  });

  keelTest('a closed tab is found by Ctrl+K and brought back', async ({ page, keel }, info) => {
    await page.setViewportSize(WIDE);
    await keel.asAdmin();
    const active = page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
    await page.goto(ZONE_LIST);
    await expect(active).toHaveAccessibleName('Zones');
    const zones = page.locator('phx-tab-bar').getByRole('tab', { name: 'Zones', exact: true });
    await zones.hover();
    await zones.locator('.tab__close-button').click();
    await expect(zones).toHaveCount(0);
    await expect(page).not.toHaveURL(ZONES);

    const search = page.locator('phx-modal');
    await page.keyboard.press('Control+k');
    const closed = search.getByRole('group', { name: 'Recently closed' }).getByRole('option');
    await expect(closed).toHaveCount(1);
    await picture(page, info, 'closed');
    await closed.click();

    await expect(page).toHaveURL(ZONES);
    await expect(search).toHaveCount(0);
    await expect(active).toHaveAccessibleName('Zones');
  });

  keelTest(
    'the button of the rail opens the same window and Escape gives the focus back',
    async ({ page, keel }) => {
      await page.setViewportSize(WIDE);
      await keel.asAdmin();
      await page.goto(START);
      const button = page.locator('keel-rail [data-rail="find"] button');
      await button.click();
      const search = page.locator('phx-modal');
      await expect(search.getByRole('combobox')).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(search).toHaveCount(0);
      await expect(button).toBeFocused();
    },
  );

  keelTest(
    'on a phone the window takes the width and hints at no keys',
    async ({ page, keel }, info) => {
      await page.setViewportSize(PHONE);
      await keel.asAdmin();
      await page.goto(START);
      await expect(page.locator('phx-topbar')).toBeVisible();
      const search = page.locator('phx-modal');
      await page.keyboard.press('Control+k');
      await expect(search.getByRole('combobox')).toBeFocused();
      await expect(search.getByRole('option').first()).toBeVisible();
      await expect(search.locator('.footer')).toBeHidden();
      await picture(page, info, 'empty');

      await search.getByRole('combobox').fill('zo');
      await expect(search.getByRole('option').first()).toBeVisible();
      await picture(page, info, 'query');
    },
  );
});
